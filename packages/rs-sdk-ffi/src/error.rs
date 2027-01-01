//! Error handling for FFI layer

use crate::{consensus_error_detail_c_string, receipt_to_json, refusal_state_around_block_to_json};
use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::DapiClientError;
use dash_sdk::dapi_grpc::tonic::Code;
use dash_sdk::dpp::consensus::codes::ErrorWithCode;
use dash_sdk::dpp::consensus::ConsensusError;
use dash_sdk::dpp::ProtocolError;
use dash_sdk::platform::identity_keys::IdentityCreateKeysError;
use std::ffi::{CStr, CString, NulError};
use std::os::raw::c_char;
use thiserror::Error;

/// Error codes returned by FFI functions
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashSDKErrorCode {
    /// Operation completed successfully
    Success = 0,
    /// Invalid parameter passed to function, including a query no node can answer as the
    /// requested result
    InvalidParameter = 1,
    /// SDK not initialized or in invalid state, including a data contract it holds that is out
    /// of date and has to be fetched again
    InvalidState = 2,
    /// Network error occurred
    NetworkError = 3,
    /// Serialization/deserialization error
    SerializationError = 4,
    /// Platform protocol error
    ProtocolError = 5,
    /// Cryptographic operation failed
    CryptoError = 6,
    /// Resource not found
    NotFound = 7,
    /// Operation timed out
    Timeout = 8,
    /// Feature not implemented
    NotImplemented = 9,
    /// Drive returned an internal error (e.g., storage-level constraint violation)
    DriveInternalError = 10,
    /// The transition may have executed, but its result could not be verified.
    /// Reconcile the original operation before submitting another transition.
    StateTransitionResultUnconfirmed = 11,
    /// A new identity was refused before anything was built, signed or sent: Platform at the
    /// protocol version the network proved would refuse its keys, and charge the asset lock or
    /// the input addresses for the refusal, or this SDK does not know that version and cannot
    /// check them. Nothing was paid: the asset lock and the input addresses are untouched.
    /// Change the keys (or update the SDK) and register again. No sent transition gives this
    /// code.
    IdentityCreateKeysRefused = 12,
    /// Internal error
    InternalError = 99,
}

/// Which family a consensus rejection belongs to, paired with the numeric
/// `consensus_code` on [`DashSDKError`].
///
/// rs-dpp numbers its consensus errors by family
/// (`packages/rs-dpp/src/errors/consensus/codes.rs`): basic 1xxxx, signature
/// 2xxxx, fee 3xxxx, state 4xxxx. The values are those of
/// `PlatformWalletFFIConsensusErrorKind` in rs-platform-wallet-ffi, so a host
/// decodes the kind of either FFI's error the same way.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashSDKConsensusErrorKind {
    /// Not a consensus rejection; pairs with `consensus_code == 0`
    ConsensusErrorKindNone = 0,
    /// Structure or version validation refused the transition
    ConsensusErrorKindBasic = 1,
    /// The transition's signature or signing key was refused
    ConsensusErrorKindSignature = 2,
    /// The fee could not be covered
    ConsensusErrorKindFee = 3,
    /// The transition was well formed but Platform state refused it
    ConsensusErrorKindState = 4,
}

impl DashSDKConsensusErrorKind {
    /// The family rs-dpp's numbering puts `code` in. `ConsensusErrorKindNone`
    /// for any other number: `ConsensusError::DefaultError` (1) names no
    /// rejection, and a wait-for-result failure that is not a consensus
    /// rejection carries a gRPC status code (1 to 16) instead.
    pub(crate) fn of_code(code: u32) -> Self {
        match code {
            10_000..=19_999 => Self::ConsensusErrorKindBasic,
            20_000..=29_999 => Self::ConsensusErrorKindSignature,
            30_000..=39_999 => Self::ConsensusErrorKindFee,
            40_000..=49_999 => Self::ConsensusErrorKindState,
            _ => Self::ConsensusErrorKindNone,
        }
    }
}

/// Error structure returned by FFI functions
///
/// `code` and `message` are the pair every host has always read.
/// `consensus_code` and `consensus_kind` name Platform's own rejection when
/// the failure was one, so a host can branch on the number instead of
/// matching the message. They are the same pair `PlatformWalletFFIResult`
/// carries. Rust allocates and frees every `DashSDKError` and hosts read it
/// through a pointer, so the two fields follow `message`.
#[repr(C)]
pub struct DashSDKError {
    /// Error code
    pub code: DashSDKErrorCode,
    /// Human-readable error message (null-terminated C string)
    /// Caller must free this with dash_sdk_error_free
    pub message: *mut c_char,
    /// The rs-dpp consensus error code Platform refused the operation with
    /// (10422 for a violated propertyConstraints rule, 41107 for a banned
    /// user), or 0 when the failure was not a consensus rejection. Real codes
    /// start at 10000, so 0 is unambiguous.
    pub consensus_code: u32,
    /// The family `consensus_code` belongs to, or `ConsensusErrorKindNone`
    /// when there is no code.
    pub consensus_kind: DashSDKConsensusErrorKind,
    /// Typed refusal fields as a JSON object with a `type` tag, or null.
    /// Owned by this error and freed by dash_sdk_error_free or dash_sdk_result_free.
    /// Never free it separately. Copies borrow it until the original is freed.
    consensus_detail: *mut c_char,
    /// The verified receipt of the refusal this error reports, as the JSON object
    /// `{"block_height": u64, "code": u32, "gas_used": i64}` (the `receipt` a refused batch's
    /// error JSON carries), or null. A quorum-signed block at `block_height` holds the exact
    /// bytes the SDK sent, refused with the nonzero `code`, and `gas_used` is the fee in credits
    /// that block's result records for them: what Platform charged for the refusal. The SDK
    /// verified it (`dash_sdk::Error::refusal_receipt`); this layer only writes it out.
    ///
    /// It does not settle anything by itself. With `code` `StateTransitionResultUnconfirmed`
    /// the submission is still unconfirmed, receipt or not: the kind's own flow accounts for
    /// the refusal and the original operation has to be reconciled. Any other code with a
    /// receipt is Platform's settled refusal, and `consensus_code` names it.
    /// Owned by this error and freed by dash_sdk_error_free or dash_sdk_result_free.
    /// Never free it separately. Copies borrow it until the original is freed.
    refusal_receipt: *mut c_char,
    /// The verified state of the refused transition's keys around the block that refused it,
    /// as the JSON object `{"before": {...}, "after": {...}}`, or null. `before` is what those
    /// keys held at the block before `refusal_receipt`'s block and `after` what they held at
    /// that block, each in a verified shape of the batch result's `state_before_block` (tag 2
    /// to 5, or `other`) with its own block's `owner_balance` and `metadata`. The SDK verified
    /// it beside the receipt (`dash_sdk::Error::refusal_state_around_block`); this layer only
    /// writes it out. It is never set without `refusal_receipt`.
    ///
    /// The pair shows what the block changed in those keys, the other transitions of that
    /// block included; the cost of the refusal alone is the receipt's `gas_used`. Null when
    /// the node sent no pair, which is an ordinary answer. Like the receipt, it settles
    /// nothing: with `code` `StateTransitionResultUnconfirmed` the submission is still
    /// unconfirmed. Owned by this error and freed by dash_sdk_error_free or
    /// dash_sdk_result_free. Never free it separately. Copies borrow it until the original is
    /// freed.
    refusal_state_around_block: *mut c_char,
}

/// Internal error type for FFI operations
#[derive(Debug, Error)]
pub enum FFIError {
    #[error("Invalid parameter: {0}")]
    InvalidParameter(String),

    #[error("SDK error: {0}")]
    SDKError(#[from] dash_sdk::Error),

    /// An SDK call failed. Renders and classifies as the
    /// `InternalError(format!("{context}: {source}"))` it replaces, and keeps
    /// `source` so the consensus code it carries reaches the host.
    #[error("Internal error: {context}: {source}")]
    SDKCallFailed {
        context: String,
        source: dash_sdk::Error,
    },

    #[error("Serialization error: {0}")]
    SerializationError(#[from] serde_json::Error),

    #[error("Invalid UTF-8 string")]
    Utf8Error(#[from] std::str::Utf8Error),

    #[error("Null pointer")]
    NullPointer,

    #[error("Internal error: {0}")]
    InternalError(String),

    #[error("Not implemented: {0}")]
    NotImplemented(String),

    #[error("Invalid state: {0}")]
    InvalidState(String),

    #[error("Not found: {0}")]
    NotFound(String),

    /// A new identity stopped by `CheckedIdentityCreate::check_now` before anything was built,
    /// signed or sent: its keys refused, or the network's protocol version not proved.
    #[error("Identity create stopped before sending: {0}")]
    IdentityCreateKeysRefused(#[source] IdentityCreateKeysError),

    #[error("String contains null byte")]
    NulError(#[from] NulError),
}

impl DashSDKError {
    /// Create a new error
    pub fn new(code: DashSDKErrorCode, message: String) -> Self {
        let c_message = CString::new(message)
            .unwrap_or_else(|_| CString::new("Error message contains null byte").unwrap());

        DashSDKError {
            code,
            message: c_message.into_raw(),
            consensus_code: 0,
            consensus_kind: DashSDKConsensusErrorKind::ConsensusErrorKindNone,
            consensus_detail: std::ptr::null_mut(),
            refusal_receipt: std::ptr::null_mut(),
            refusal_state_around_block: std::ptr::null_mut(),
        }
    }

    /// Create a success result
    pub fn success() -> Self {
        DashSDKError {
            code: DashSDKErrorCode::Success,
            message: std::ptr::null_mut(),
            consensus_code: 0,
            consensus_kind: DashSDKConsensusErrorKind::ConsensusErrorKindNone,
            consensus_detail: std::ptr::null_mut(),
            refusal_receipt: std::ptr::null_mut(),
            refusal_state_around_block: std::ptr::null_mut(),
        }
    }

    /// Typed fields borrowed until the error is freed or stamped again.
    pub fn consensus_detail(&self) -> Option<&CStr> {
        // SAFETY: only this owner sets the pointer, from CString::into_raw.
        (!self.consensus_detail.is_null()).then(|| unsafe { CStr::from_ptr(self.consensus_detail) })
    }

    fn clear_consensus_detail(&mut self) {
        if !self.consensus_detail.is_null() {
            // SAFETY: the error owns this allocation exclusively.
            unsafe { drop(CString::from_raw(self.consensus_detail)) };
            self.consensus_detail = std::ptr::null_mut();
        }
    }

    /// The refusal's receipt JSON, borrowed until the error is freed or stamped again.
    pub fn refusal_receipt(&self) -> Option<&CStr> {
        // SAFETY: only this owner sets the pointer, from CString::into_raw.
        (!self.refusal_receipt.is_null()).then(|| unsafe { CStr::from_ptr(self.refusal_receipt) })
    }

    fn clear_refusal_receipt(&mut self) {
        if !self.refusal_receipt.is_null() {
            // SAFETY: the error owns this allocation exclusively.
            unsafe { drop(CString::from_raw(self.refusal_receipt)) };
            self.refusal_receipt = std::ptr::null_mut();
        }
    }

    /// Write out the receipt of the refusal `error` reports, when the SDK verified one
    /// (`dash_sdk::Error::refusal_receipt`), replacing any earlier one. Marshalling only: which
    /// errors carry a receipt, and what it settles, is the SDK's.
    pub(crate) fn with_refusal_receipt_of(mut self, error: &dash_sdk::Error) -> Self {
        self.clear_refusal_receipt();
        if let Some(receipt) = error.refusal_receipt() {
            // JSON text of numbers holds no NUL byte.
            if let Ok(json) = CString::new(receipt_to_json(&Some(*receipt)).to_string()) {
                self.refusal_receipt = json.into_raw();
            }
        }
        self
    }

    /// The JSON of the state around the refusal's block, borrowed until the error is freed or
    /// stamped again.
    pub fn refusal_state_around_block(&self) -> Option<&CStr> {
        // SAFETY: only this owner sets the pointer, from CString::into_raw.
        (!self.refusal_state_around_block.is_null())
            .then(|| unsafe { CStr::from_ptr(self.refusal_state_around_block) })
    }

    fn clear_refusal_state_around_block(&mut self) {
        if !self.refusal_state_around_block.is_null() {
            // SAFETY: the error owns this allocation exclusively.
            unsafe { drop(CString::from_raw(self.refusal_state_around_block)) };
            self.refusal_state_around_block = std::ptr::null_mut();
        }
    }

    /// Write out the state around the block of the refusal `error` reports, when the SDK
    /// verified one beside its receipt (`dash_sdk::Error::refusal_state_around_block`),
    /// replacing any earlier one. Marshalling only, as [`Self::with_refusal_receipt_of`] is.
    pub(crate) fn with_refusal_state_around_block_of(mut self, error: &dash_sdk::Error) -> Self {
        self.clear_refusal_state_around_block();
        if let Some(state) = error.refusal_state_around_block() {
            // serde_json escapes any NUL byte a string value holds, so the text holds none.
            if let Ok(json) = CString::new(refusal_state_around_block_to_json(state).to_string()) {
                self.refusal_state_around_block = json.into_raw();
            }
        }
        self
    }

    /// A node can report just the code. Only a recognized family replaces the verdict.
    pub(crate) fn with_consensus(mut self, code: u32, error: Option<&ConsensusError>) -> Self {
        let kind = DashSDKConsensusErrorKind::of_code(code);
        if kind != DashSDKConsensusErrorKind::ConsensusErrorKindNone {
            self.consensus_code = code;
            self.consensus_kind = kind;
            self.clear_consensus_detail();
            if let Some(detail) = error.and_then(consensus_error_detail_c_string) {
                self.consensus_detail = detail.into_raw();
            }
        }
        self
    }

    /// Stamp the consensus rejection `error` carries, if any, onto this error.
    ///
    /// Leaves `code` and `message` alone: hosts already branch on them, so the
    /// consensus code goes beside them rather than in place of them.
    pub fn with_consensus_error_of(self, error: &dash_sdk::Error) -> Self {
        match consensus_code_of(error) {
            Some(code) => self.with_consensus(code, error.consensus_error()),
            None => self,
        }
    }
}

/// The consensus error code in the shapes a Platform refusal reaches the SDK
/// in: a CheckTx refusal decoded from the `dash-serialized-consensus-error-bin`
/// gRPC metadata (the same `Protocol(ConsensusError)` the SDK's own checks
/// return before broadcasting), a wait-for-result failure, and the retry
/// envelope around either. A wait-for-result failure keeps its `code` even
/// when its consensus error did not come with it.
fn consensus_code_of(error: &dash_sdk::Error) -> Option<u32> {
    match error {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(consensus_error)) => {
            Some(consensus_error.code())
        }
        dash_sdk::Error::StateTransitionBroadcastError(broadcast_error) => Some(
            broadcast_error
                .cause
                .as_ref()
                .map_or(broadcast_error.code, |cause| cause.code()),
        ),
        dash_sdk::Error::NoAvailableAddressesToRetry(last_error) => consensus_code_of(last_error),
        _ => None,
    }
}

/// Whether the SDK has no context provider, or one set up so that it cannot serve, or one that
/// does not hold a data contract an answer is verified with, which the SDK reports once giving
/// it the contract did not help: the host has to configure the SDK differently, and no node or
/// retry changes that, whatever words the message holds.
fn is_context_provider_misconfigured(error: &dash_sdk::Error) -> bool {
    matches!(
        error,
        dash_sdk::Error::ContextProviderError(
            dash_sdk::error::ContextProviderError::Config(_)
                | dash_sdk::error::ContextProviderError::DataContractsNotHeld { .. }
        )
    )
}

impl FFIError {
    /// `source` with the message `"{context}: {source}"`, keeping the SDK
    /// error so its consensus code, quorum-source category and context-provider
    /// misconfiguration reach the host.
    pub fn sdk_call_failed(context: impl Into<String>, source: dash_sdk::Error) -> Self {
        FFIError::SDKCallFailed {
            context: context.into(),
            source,
        }
    }
}

impl From<FFIError> for DashSDKError {
    fn from(err: FFIError) -> Self {
        let (code, message) = match &err {
            FFIError::InvalidParameter(_) => (DashSDKErrorCode::InvalidParameter, err.to_string()),
            FFIError::SDKCallFailed { source, .. } => {
                let code = if source.is_state_transition_result_unconfirmed() {
                    DashSDKErrorCode::StateTransitionResultUnconfirmed
                } else if source.is_quorum_source_unavailable() {
                    DashSDKErrorCode::NetworkError
                } else if is_context_provider_misconfigured(source)
                    || matches!(source, dash_sdk::Error::StaleDataContract { .. })
                {
                    DashSDKErrorCode::InvalidState
                } else {
                    DashSDKErrorCode::InternalError
                };
                (code, err.to_string())
            }
            FFIError::SDKError(sdk_err) => sdk_error_code_and_message(sdk_err),
            FFIError::IdentityCreateKeysRefused(refusal) => {
                identity_create_keys_refusal_code_and_message(refusal)
            }
            FFIError::SerializationError(_) => {
                (DashSDKErrorCode::SerializationError, err.to_string())
            }
            FFIError::Utf8Error(_) => (DashSDKErrorCode::InvalidParameter, err.to_string()),
            FFIError::NullPointer => (
                DashSDKErrorCode::InvalidParameter,
                "Null pointer".to_string(),
            ),
            FFIError::InternalError(_) => (DashSDKErrorCode::InternalError, err.to_string()),
            FFIError::NotImplemented(_) => (DashSDKErrorCode::NotImplemented, err.to_string()),
            FFIError::InvalidState(_) => (DashSDKErrorCode::InvalidState, err.to_string()),
            FFIError::NotFound(_) => (DashSDKErrorCode::NotFound, err.to_string()),
            FFIError::NulError(_) => (DashSDKErrorCode::InvalidParameter, err.to_string()),
        };

        let error = DashSDKError::new(code, message);
        match &err {
            FFIError::SDKError(source) | FFIError::SDKCallFailed { source, .. } => error
                .with_consensus_error_of(source)
                .with_refusal_receipt_of(source)
                .with_refusal_state_around_block_of(source),
            _ => error,
        }
    }
}

/// The code and message an SDK error reaches the host with.
fn sdk_error_code_and_message(sdk_err: &dash_sdk::Error) -> (DashSDKErrorCode, String) {
    // Extract more detailed error information
    let error_str = sdk_err.to_string();

    // Match typed enum variants first — string matching can collide with
    // substrings inside Drive messages (e.g., "data contract not found"
    // emitted as a DriveInternalError would otherwise be misclassified
    // as NotFound).
    if sdk_err.is_state_transition_result_unconfirmed() {
        (
            DashSDKErrorCode::StateTransitionResultUnconfirmed,
            error_str,
        )
    } else if let dash_sdk::Error::DriveInternalError(inner) = sdk_err {
        // The DriveInternalError code already conveys the classification;
        // emit only the inner Drive message so downstream FFI consumers
        // don't double-render the "Drive internal error: " prefix.
        (DashSDKErrorCode::DriveInternalError, inner.clone())
    } else if matches!(sdk_err, dash_sdk::Error::MissingDependency(..)) {
        // A proved absence of something the request needs. Its message names
        // the missing object by its id, a base58 string that can hold
        // "dapi", "timeout" or "connection", so it is classified by its
        // variant before the substring fallbacks below.
        (DashSDKErrorCode::NotFound, error_str)
    } else if let dash_sdk::Error::InvalidRequest(reason) = sdk_err {
        // The caller's request has to change: no node answers it as the
        // requested result type, whatever words its message holds.
        (DashSDKErrorCode::InvalidParameter, reason.clone())
    } else if matches!(sdk_err, dash_sdk::Error::StaleDataContract { .. }) {
        // The contract the client holds is out of date, whatever words the
        // message holds: the host has to fetch it again. No node is at fault.
        (DashSDKErrorCode::InvalidState, error_str)
    } else if matches!(sdk_err, dash_sdk::Error::ProtocolVersionNotActive { .. }) {
        // The SDK refused a request the network cannot serve yet, without
        // sending it, and retrying sooner does not help. Unless the query for
        // the network's version failed for a reason that can pass: then the
        // network may serve it already, and the failure is the network's. A
        // failed query is kept in the message either way.
        let code = if sdk_err.is_transient_protocol_version_refusal() {
            DashSDKErrorCode::NetworkError
        } else {
            DashSDKErrorCode::ProtocolError
        };
        match std::error::Error::source(sdk_err) {
            Some(cause) => (code, format!("{error_str}: {cause}")),
            None => (code, error_str),
        }
    } else if let Some(code) = node_refusal_code(sdk_err) {
        // The request itself was refused as invalid: the caller has to change
        // it. Not a network failure, and never an empty result.
        (code, error_str)
    } else if matches!(
        sdk_err,
        dash_sdk::Error::DapiClientError(_)
            | dash_sdk::Error::NoAvailableAddressesToRetry(_)
            // A node answered with stale metadata, for example signed at a
            // protocol version below the one the request needs; another node may
            // serve it, whatever protocol words the message holds.
            | dash_sdk::Error::StaleNode(_)
    ) {
        // Transport / connectivity failure (e.g. all DAPI nodes
        // unreachable or serving expired TLS certificates). Match the
        // typed variant rather than the Display string: the message
        // ("Dapi client error: transport error: ...") matches none of
        // the substrings below, so it would otherwise fall through to
        // InternalError and surface in the UI as a misleading
        // "Internal Error" for what is really a network problem.
        (DashSDKErrorCode::NetworkError, error_str)
    } else if sdk_err.is_quorum_source_unavailable() {
        // The quorum service that vouches for quorum keys gave no
        // answer, so a proof could not be checked: transient and
        // network-side, whatever words its message happens to hold.
        (DashSDKErrorCode::NetworkError, error_str)
    } else if is_context_provider_misconfigured(sdk_err) {
        (DashSDKErrorCode::InvalidState, error_str)
    } else if matches!(
        sdk_err,
        dash_sdk::Error::Proof(dash_sdk::ProofVerifierError::QuorumKeyUnavailable { .. })
    ) {
        // The answer could not be verified for want of a quorum's key. Its message may say
        // that the quorum was not found, which is no proved absence of what was asked for.
        (DashSDKErrorCode::InternalError, error_str)
    } else if matches!(sdk_err, dash_sdk::Error::TimeoutReached(_, _))
        || error_str.contains("timeout")
        || error_str.contains("Timeout")
    {
        // Typed SDK timeout, plus a substring fallback for timeouts
        // surfaced inside other error types' Display strings.
        (DashSDKErrorCode::Timeout, error_str)
    } else if error_str.contains("I/O error") || error_str.contains("connection") {
        (
            DashSDKErrorCode::NetworkError,
            format!("Network connection failed: {}", error_str),
        )
    } else if error_str.contains("DAPI") || error_str.contains("dapi") {
        // Check for specific DAPI issues
        if error_str.contains("No available addresses") || error_str.contains("empty address list")
        {
            (DashSDKErrorCode::NetworkError,
             "Cannot connect to network: No DAPI addresses configured. The SDK needs masternode quorum information to connect to the network.".to_string())
        } else {
            (
                DashSDKErrorCode::NetworkError,
                format!("DAPI error: {}", error_str),
            )
        }
    } else if error_str.contains("protocol") || error_str.contains("Protocol") {
        (DashSDKErrorCode::ProtocolError, error_str)
    } else if error_str.contains("not found") || error_str.contains("Not found") {
        (DashSDKErrorCode::NotFound, error_str)
    } else {
        // Unclassified SDK error: pass the original message through
        // unchanged and map to InternalError rather than guessing a
        // network cause. (Previously this hardcoded a "Failed to fetch
        // balances:" prefix and the NetworkError code, mislabeling
        // unrelated failures such as proof-verification errors from
        // getDataContractHistory.)
        (DashSDKErrorCode::InternalError, error_str)
    }
}

/// The code and message of a new identity's keys refused before anything was built, signed or
/// sent ([`FFIError::IdentityCreateKeysRefused`]).
///
/// Every refusal of the keys themselves, and of a network version this build cannot check them
/// at, is [`DashSDKErrorCode::IdentityCreateKeysRefused`], which no sent transition gives. It
/// carries no `consensus_code`: Platform refused nothing, the SDK did, so a host does not take
/// it for Platform's verdict on a transition it paid for. A network version that could not be
/// proved keeps the code of the SDK error that stopped the proof (a network error can pass), with
/// a message that says nothing was sent.
fn identity_create_keys_refusal_code_and_message(
    refusal: &IdentityCreateKeysError,
) -> (DashSDKErrorCode, String) {
    match refusal {
        IdentityCreateKeysError::NetworkVersion(source) => {
            let (code, message) = sdk_error_code_and_message(source);
            (
                code,
                format!(
                    "could not prove the network's protocol version to check the identity keys, \
                     so nothing was sent: {message}"
                ),
            )
        }
        IdentityCreateKeysError::UnknownProtocolVersion { .. }
        | IdentityCreateKeysError::NotActive { .. }
        | IdentityCreateKeysError::DisabledKey { .. }
        | IdentityCreateKeysError::Refused { .. }
        | IdentityCreateKeysError::Check(_) => (
            DashSDKErrorCode::IdentityCreateKeysRefused,
            format!("refused before anything was sent: {refusal}"),
        ),
    }
}

/// Free an error and both strings it owns
///
/// # Safety
/// - `error` must be a pointer previously returned by this SDK or null (no-op).
/// - After this call, `error` becomes invalid and must not be used again.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_error_free(error: *mut DashSDKError) {
    if error.is_null() {
        return;
    }

    let mut error = Box::from_raw(error);
    error.clear_consensus_detail();
    error.clear_refusal_receipt();
    error.clear_refusal_state_around_block();
    if !error.message.is_null() {
        let _ = CString::from_raw(error.message);
    }
}

/// Helper macro for FFI error handling
#[macro_export]
macro_rules! ffi_result {
    ($expr:expr) => {
        match $expr {
            Ok(val) => val,
            Err(e) => {
                let error: $crate::DashSDKError = e.into();
                return Box::into_raw(Box::new(error));
            }
        }
    };
}

/// The error code of a refusal of the request itself, read from a gRPC `InvalidArgument`
/// status (for example a moderation list the contract does not keep): the caller has to change
/// the request. `None` for every other status and every transport failure, which stay network
/// failures. A gRPC `NotFound` among them: a node's word that something is absent is not
/// proved, and `NotFound` is kept for an absence a proof showed (`Error::MissingDependency`).
fn node_refusal_code(error: &dash_sdk::Error) -> Option<DashSDKErrorCode> {
    let dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(status))) =
        error
    else {
        return None;
    };
    match status.code() {
        Code::InvalidArgument => Some(DashSDKErrorCode::InvalidParameter),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    use dash_sdk::{error::ContextProviderError, Error as SdkError, ProofVerifierError};

    #[test]
    fn should_classify_missing_quorum_history_by_what_the_host_can_do() {
        for exhausted in [false, true] {
            for source in [
                SdkError::ContextProviderError(ContextProviderError::QuorumHistoryNotCovered(1)),
                SdkError::Proof(ProofVerifierError::QuorumKeyUnavailable {
                    quorum_type: 106,
                    quorum_hash: [2; 32],
                    core_chain_locked_height: 1,
                    error: ContextProviderError::QuorumHistoryNotCovered(1),
                }),
            ] {
                let (source, expected) = if exhausted {
                    (
                        SdkError::NoAvailableAddressesToRetry(Box::new(source)),
                        DashSDKErrorCode::NetworkError,
                    )
                } else {
                    (source, DashSDKErrorCode::InternalError)
                };
                let error: DashSDKError = FFIError::SDKError(source).into();
                unsafe { drop(CString::from_raw(error.message)) };
                assert_eq!(error.code, expected);
            }
        }
    }

    mod unconfirmed_result {
        use super::*;
        use crate::types::{dash_sdk_result_free, DashSDKResult};
        use dash_sdk::dpp::address_funds::PlatformAddress;
        use dash_sdk::dpp::consensus::state::address_funds::AddressInvalidNonceError;
        use dash_sdk::dpp::consensus::ConsensusError;
        use std::time::Duration;

        fn nonce_refusal() -> dash_sdk::Error {
            let consensus: ConsensusError =
                AddressInvalidNonceError::new(PlatformAddress::P2pkh([7; 20]), 1, 2).into();
            consensus.into()
        }

        /// Both public error ownership paths must retain the phase and copyable
        /// diagnostics, even if retry exhaustion surrounds the SDK marker.
        #[test]
        fn should_preserve_unconfirmed_results_through_both_ffi_wrappers_and_free_paths() {
            for contextual in [false, true] {
                for retry_envelopes in 0..=2 {
                    for source in [
                        dash_sdk::Error::TimeoutReached(Duration::from_secs(1), "wait".into()),
                        dash_sdk::Error::InvalidProvedResponse(
                            "unexpected identity in proof".into(),
                        ),
                        nonce_refusal(),
                    ] {
                        let diagnostic = source.to_string();
                        let mut source =
                            dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(source));
                        for _ in 0..retry_envelopes {
                            source = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(source));
                        }
                        let direct_message = source.to_string();
                        let error = if contextual {
                            FFIError::sdk_call_failed("Failed to top up identity and wait", source)
                        } else {
                            FFIError::SDKError(source)
                        };
                        let expected_message = if contextual {
                            error.to_string()
                        } else {
                            direct_message
                        };
                        let mut result = DashSDKResult::error(error.into());
                        assert!(result.data.is_null());
                        let message = unsafe {
                            let converted = &*result.error;
                            assert_eq!(
                                converted.code,
                                DashSDKErrorCode::StateTransitionResultUnconfirmed
                            );
                            assert_eq!(converted.code as u32, 11);
                            assert_eq!(converted.consensus_code, 0);
                            assert_eq!(
                                converted.consensus_kind,
                                DashSDKConsensusErrorKind::ConsensusErrorKindNone
                            );
                            let message = CStr::from_ptr(converted.message)
                                .to_str()
                                .unwrap()
                                .to_owned();
                            if contextual {
                                dash_sdk_result_free(&mut result);
                                assert!(result.error.is_null());
                                dash_sdk_result_free(&mut result);
                            } else {
                                // The direct Swift top-up wrapper uses this free function.
                                dash_sdk_error_free(result.error);
                            }
                            message
                        };
                        assert_eq!(message, expected_message);
                        assert!(message.contains(&diagnostic));
                    }
                }
            }
        }

        #[test]
        fn should_keep_definite_nonce_refusals_and_unmarked_failures_unchanged() {
            for contextual in [false, true] {
                for (source, expected_code, expected_consensus) in [
                    (nonce_refusal(), DashSDKErrorCode::ProtocolError, 40603),
                    (
                        dash_sdk::Error::TimeoutReached(Duration::from_secs(1), "wait".into()),
                        DashSDKErrorCode::Timeout,
                        0,
                    ),
                    (
                        dash_sdk::Error::InvalidProvedResponse("unexpected identity".into()),
                        DashSDKErrorCode::InternalError,
                        0,
                    ),
                ] {
                    let error = if contextual {
                        FFIError::sdk_call_failed("Failed before submission", source)
                    } else {
                        FFIError::SDKError(source)
                    };
                    let mut result = DashSDKResult::error(error.into());
                    unsafe {
                        assert_eq!(
                            (*result.error).code,
                            if contextual {
                                DashSDKErrorCode::InternalError
                            } else {
                                expected_code
                            }
                        );
                        assert_eq!((*result.error).consensus_code, expected_consensus);
                        dash_sdk_result_free(&mut result);
                    }
                    assert!(result.error.is_null());
                }
            }
        }
    }

    /// The code, consensus code and message a host reads for `error`, freeing the message.
    fn read(error: FFIError) -> (DashSDKErrorCode, u32, String) {
        let error: DashSDKError = error.into();
        // SAFETY: the message is the CString `DashSDKError::new` just allocated.
        let message = unsafe { CString::from_raw(error.message) }
            .into_string()
            .expect("a UTF-8 message");
        (error.code, error.consensus_code, message)
    }

    /// Every refusal of a new identity's keys, and of a network version this build cannot check
    /// them at, reaches the host as `IdentityCreateKeysRefused`, which no sent transition
    /// gives, with no consensus code: Platform refused nothing. A network version that could not
    /// be proved keeps the code of the failure that stopped the proof, which can pass, and says
    /// that nothing was sent.
    #[test]
    fn should_give_identity_key_refusals_their_own_code_and_no_consensus_code() {
        use dash_sdk::dpp::address_funds::PlatformAddress;
        use dash_sdk::dpp::consensus::state::address_funds::AddressInvalidNonceError;
        use dash_sdk::dpp::consensus::ConsensusError;

        let consensus: ConsensusError =
            AddressInvalidNonceError::new(PlatformAddress::P2pkh([7; 20]), 1, 2).into();
        for refusal in [
            IdentityCreateKeysError::UnknownProtocolVersion {
                network: 99,
                latest_supported: 16,
            },
            IdentityCreateKeysError::NotActive {
                active_from: 16,
                network: 15,
            },
            IdentityCreateKeysError::DisabledKey { key_id: 1 },
            IdentityCreateKeysError::Refused {
                network: 16,
                error: Box::new(consensus),
            },
            IdentityCreateKeysError::Check(Box::new(ProtocolError::Generic(
                "no rules".to_string(),
            ))),
        ] {
            let reason = refusal.to_string();
            let (code, consensus_code, message) =
                read(FFIError::IdentityCreateKeysRefused(refusal));
            assert_eq!(
                code,
                DashSDKErrorCode::IdentityCreateKeysRefused,
                "{message}"
            );
            assert_eq!(code as u32, 12);
            assert_eq!(consensus_code, 0, "{message}");
            assert_eq!(
                message,
                format!("refused before anything was sent: {reason}")
            );
        }

        let unavailable = dash_sdk::Error::DapiClientError(DapiClientError::Transport(
            TransportError::Grpc(dash_sdk::dapi_grpc::tonic::Status::unavailable("node down")),
        ));
        let (code, consensus_code, message) = read(FFIError::IdentityCreateKeysRefused(
            IdentityCreateKeysError::NetworkVersion(Box::new(unavailable)),
        ));
        assert_eq!(code, DashSDKErrorCode::NetworkError, "{message}");
        assert_eq!(consensus_code, 0);
        assert!(
            message.starts_with(
                "could not prove the network's protocol version to check the identity keys, so \
                 nothing was sent: "
            ) && message.contains("node down"),
            "{message}"
        );
    }

    fn classify(err: dash_sdk::Error) -> DashSDKErrorCode {
        let dash_sdk_error: DashSDKError = FFIError::SDKError(err).into();
        let code = dash_sdk_error.code;
        // Free the message we allocated via DashSDKError::new.
        unsafe {
            if !dash_sdk_error.message.is_null() {
                let _ = CString::from_raw(dash_sdk_error.message);
            }
        }
        code
    }

    /// An SDK without a context provider cannot verify any proof. The host has to set the
    /// SDK up differently, so it reads an invalid state that says what is missing, not a
    /// proof failure it might blame on the network, also when the error carries the context
    /// of the operation that failed.
    #[test]
    fn should_map_a_missing_context_provider_to_invalid_state() {
        let missing = || dash_sdk::Error::from(dash_sdk::ProofVerifierError::ContextProviderNotSet);
        for contextual in [false, true] {
            let error = if contextual {
                FFIError::sdk_call_failed("Failed to put identity and wait", missing())
            } else {
                FFIError::SDKError(missing())
            };
            let expected_message = if contextual {
                error.to_string()
            } else {
                missing().to_string()
            };
            let dash_sdk_error: DashSDKError = error.into();
            let message = unsafe {
                let message = CStr::from_ptr(dash_sdk_error.message)
                    .to_string_lossy()
                    .into_owned();
                let _ = CString::from_raw(dash_sdk_error.message);
                message
            };
            assert_eq!(
                dash_sdk_error.code,
                DashSDKErrorCode::InvalidState,
                "contextual {contextual}: {message}"
            );
            assert_eq!(message, expected_message);
            assert!(message.contains("context provider is not set"), "{message}");
        }
    }

    /// The quorum service that vouches for quorum keys gave no answer: a
    /// network problem the app can retry, not an internal error.
    #[test]
    fn quorum_source_unavailable_maps_to_network_error() {
        let err = dash_sdk::Error::ContextProviderError(
            dash_sdk::error::ContextProviderError::QuorumSourceUnavailable(
                "current quorums: HTTP 500 from https://quorums.example/quorums".to_string(),
            ),
        );
        assert_eq!(classify(err), DashSDKErrorCode::NetworkError);
    }

    /// Contextual typed-write failures retain the quorum source's network
    /// category and the exact operation context shown to the host.
    #[test]
    fn should_preserve_wrapped_quorum_source_failures_as_network_errors() {
        let source = dash_sdk::Error::ContextProviderError(
            dash_sdk::error::ContextProviderError::QuorumSourceUnavailable(
                "trusted quorum source is offline".to_string(),
            ),
        );
        let error = FFIError::sdk_call_failed("Failed to put identity and wait", source);
        let expected_message = error.to_string();
        let converted: DashSDKError = error.into();
        let message = unsafe {
            let message = CStr::from_ptr(converted.message)
                .to_string_lossy()
                .into_owned();
            let _ = CString::from_raw(converted.message);
            message
        };
        assert_eq!(converted.code, DashSDKErrorCode::NetworkError);
        assert_eq!(message, expected_message);
        assert!(message.contains("Failed to put identity and wait"));
    }

    /// Other contextual SDK failures keep their existing classification,
    /// even when their message resembles a network failure.
    #[test]
    fn should_keep_other_wrapped_sdk_failures_as_internal_errors() {
        for source in [
            dash_sdk::Error::Generic("connection timeout".to_string()),
            dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(dash_sdk::Error::Generic(
                "connection timeout".to_string(),
            ))),
        ] {
            let error = FFIError::sdk_call_failed("Failed to put identity and wait", source);
            let converted: DashSDKError = error.into();
            unsafe {
                let _ = CString::from_raw(converted.message);
            }
            assert_eq!(converted.code, DashSDKErrorCode::InternalError);
        }
    }

    /// Retry exhaustion preserves trusted-source attribution with and
    /// without contextual wrapping, including nested retry envelopes.
    #[test]
    fn should_preserve_retry_wrapped_quorum_source_failures_as_network_errors() {
        for contextual in [false, true] {
            let source = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
                dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
                    dash_sdk::Error::ContextProviderError(
                        dash_sdk::error::ContextProviderError::QuorumSourceUnavailable(
                            "trusted quorum source is offline".to_string(),
                        ),
                    ),
                )),
            ));
            let direct_message = source.to_string();
            let error = if contextual {
                FFIError::sdk_call_failed("Failed to put identity and wait", source)
            } else {
                FFIError::SDKError(source)
            };
            let expected_message = if contextual {
                error.to_string()
            } else {
                direct_message
            };
            let converted: DashSDKError = error.into();
            let message = unsafe {
                let message = CStr::from_ptr(converted.message)
                    .to_string_lossy()
                    .into_owned();
                let _ = CString::from_raw(converted.message);
                message
            };
            assert_eq!(converted.code, DashSDKErrorCode::NetworkError);
            assert_eq!(message, expected_message);
        }
    }

    /// A request the network cannot serve yet is refused before it is sent: a protocol
    /// error, not a network one, whatever words a method name holds. When the query for the
    /// network's version failed, the network may serve it already: that failure is the
    /// network's, and the host reads it in the message.
    #[test]
    fn should_map_a_request_the_network_cannot_serve_yet_to_protocol_error() {
        for (cause, pinned, expected) in [
            (None, false, DashSDKErrorCode::ProtocolError),
            (None, true, DashSDKErrorCode::ProtocolError),
            (
                Some(dash_sdk::Error::Generic(
                    "dapi: request timeout, connection refused".to_string(),
                )),
                false,
                DashSDKErrorCode::NetworkError,
            ),
            // The context provider is configured so that it can never give quorum keys:
            // the version can never be verified, so retrying does not help.
            (
                Some(dash_sdk::Error::Proof(
                    dash_sdk::ProofVerifierError::QuorumKeyUnavailable {
                        quorum_type: 106,
                        quorum_hash: [2; 32],
                        core_chain_locked_height: 1,
                        error: dash_sdk::error::ContextProviderError::Config(
                            "no quorum source; connection refused".to_string(),
                        ),
                    },
                )),
                false,
                DashSDKErrorCode::ProtocolError,
            ),
            // The host's callback failed this time: the key may come later.
            (
                Some(dash_sdk::Error::Proof(
                    dash_sdk::ProofVerifierError::QuorumKeyUnavailable {
                        quorum_type: 106,
                        quorum_hash: [2; 32],
                        core_chain_locked_height: 1,
                        error: dash_sdk::error::ContextProviderError::Generic(
                            "host callback failed; connection refused".to_string(),
                        ),
                    },
                )),
                false,
                DashSDKErrorCode::NetworkError,
            ),
        ] {
            let has_cause = cause.is_some();
            let err = dash_sdk::Error::ProtocolVersionNotActive {
                method: "get_contract_fee_pots",
                required: 14,
                feature: None,
                network: 13,
                pinned,
                cause: cause.map(Box::new),
            };
            let dash_sdk_error: DashSDKError = FFIError::SDKError(err).into();
            let message = unsafe {
                let message = CStr::from_ptr(dash_sdk_error.message)
                    .to_string_lossy()
                    .into_owned();
                let _ = CString::from_raw(dash_sdk_error.message);
                message
            };
            assert_eq!(dash_sdk_error.code, expected, "{message}");
            assert!(message.contains("get_contract_fee_pots"), "{message}");
            assert_eq!(
                message.contains("connection refused"),
                has_cause,
                "{message}"
            );
        }
    }

    /// A request no node answers as the requested result type is the caller's to change,
    /// whatever words its message holds: an invalid parameter, never the protocol, not-found
    /// or internal code its message text would otherwise select.
    #[test]
    fn should_map_a_request_no_node_can_answer_as_its_result_type_to_invalid_parameter() {
        for reason in [
            "the documents projection cannot be grouped; protocol version 14",
            "document type not found in contract",
            "expected one document, the verified answer holds 2",
        ] {
            assert_eq!(
                classify(dash_sdk::Error::InvalidRequest(reason.to_string())),
                DashSDKErrorCode::InvalidParameter,
                "{reason}"
            );
        }
    }

    /// A contract the client holds that is out of date is not a protocol error, although the
    /// message speaks of a contract version: the host fetches the contract again.
    #[test]
    fn should_map_an_outdated_contract_to_invalid_state() {
        let outdated = || dash_sdk::Error::StaleDataContract {
            contract_id: dash_sdk::platform::Identifier::new([5; 32]),
        };
        assert_eq!(classify(outdated()), DashSDKErrorCode::InvalidState);
        let error = DashSDKError::from(FFIError::sdk_call_failed("Failed to fetch", outdated()));
        assert_eq!(error.code, DashSDKErrorCode::InvalidState);
    }

    /// A contract the SDK could not give its context provider is for the host to set right,
    /// not a failure of the network, although the message may hold any word inside an id.
    #[test]
    fn should_map_a_contract_the_context_provider_does_not_hold_to_invalid_state() {
        let not_held = || {
            dash_sdk::Error::ContextProviderError(
                dash_sdk::error::ContextProviderError::DataContractsNotHeld {
                    contract_ids: vec![dash_sdk::platform::Identifier::new([5; 32])],
                },
            )
        };
        assert_eq!(classify(not_held()), DashSDKErrorCode::InvalidState);
        let error = DashSDKError::from(FFIError::sdk_call_failed("Failed to fetch", not_held()));
        let code = error.code;
        unsafe { dash_sdk_error_free(Box::into_raw(Box::new(error))) };
        assert_eq!(code, DashSDKErrorCode::InvalidState);
    }

    /// An answer signed by a quorum the SDK has no key for was not verified, so it says nothing
    /// of whether what was asked for exists, although the message says "not found".
    #[test]
    fn should_not_report_a_missing_quorum_key_as_not_found() {
        let missing_key = dash_sdk::Error::Proof(ProofVerifierError::QuorumKeyUnavailable {
            quorum_type: 106,
            quorum_hash: [2; 32],
            core_chain_locked_height: 1,
            error: ContextProviderError::InvalidQuorum(
                "Quorum not found in cache for hash: 0202".to_string(),
            ),
        });
        assert_eq!(classify(missing_key), DashSDKErrorCode::InternalError);
    }

    /// A node behind the network answered a request with stale metadata: another node
    /// may serve it, so it is a network error, not the protocol error a host reads as
    /// "the network cannot serve this yet", although the message names a protocol version.
    #[test]
    fn should_map_a_stale_node_to_network_error() {
        for stale in [
            dash_sdk::error::StaleNodeError::BehindProtocolUpgrade {
                required: 14,
                signed: 13,
            },
            dash_sdk::error::StaleNodeError::Height {
                expected_height: 100,
                received_height: 90,
                tolerance_blocks: 1,
            },
        ] {
            let message = stale.to_string();
            assert_eq!(
                classify(dash_sdk::Error::StaleNode(stale)),
                DashSDKErrorCode::NetworkError,
                "{message}"
            );
        }
    }

    /// What the SDK's retry loop ends a document request with when its node answered at an
    /// older protocol version than the SDK's and then no node was left to ask.
    async fn every_node_answered_at_an_older_protocol_version() -> dash_sdk::Error {
        every_node_answered_with(|| {
            dash_sdk::Error::StaleNode(dash_sdk::error::StaleNodeError::ProtocolVersion {
                expected_protocol_version: 14,
                received_protocol_version: 13,
            })
        })
        .await
    }

    /// What the SDK's retry loop ends a request with when its node gave an answer this build
    /// could not read, on a network proven to run a protocol version newer than the build
    /// knows, and then no node was left to ask. The verifier's own text holds words the
    /// fallbacks below read as a timeout, a connection failure and a DAPI error.
    async fn every_node_answered_in_a_form_of_a_newer_protocol_version() -> dash_sdk::Error {
        every_node_answered_with(|| {
            dash_sdk::Error::StaleNode(dash_sdk::error::StaleNodeError::NewerProtocolVersion {
                supported_protocol_version: 15,
                network_protocol_version: 16,
                error: Box::new(drive_proof_verifier::Error::ProtocolError {
                    error: "timeout on a DAPI connection".to_string(),
                }),
            })
        })
        .await
    }

    /// What the SDK's retry loop ends a request with when its node answered with `spared`,
    /// an answer that does not get the node banned, and then no node was left to ask.
    async fn every_node_answered_with(spared: fn() -> dash_sdk::Error) -> dash_sdk::Error {
        use dash_sdk::dapi_client::{
            Address, AddressList, DapiClientError, ExecutionError, ExecutionResponse,
        };
        use std::sync::atomic::{AtomicBool, Ordering};

        let node: Address = "http://127.0.0.1:1".parse().expect("address");
        let mut address_list = AddressList::new();
        address_list.add(node.clone());
        let settings = dash_sdk::RequestSettings {
            retries: Some(5),
            ..Default::default()
        };
        let asked = AtomicBool::new(false);
        let error = dash_sdk::sync::retry(&address_list, settings, |_settings| {
            let first = !asked.swap(true, Ordering::Relaxed);
            let node = node.clone();
            async move {
                Err::<ExecutionResponse<()>, _>(if first {
                    ExecutionError {
                        possibly_accepted: false,
                        inner: spared(),
                        retries: 0,
                        address: Some(node),
                    }
                } else {
                    ExecutionError {
                        possibly_accepted: false,
                        inner: dash_sdk::Error::DapiClientError(
                            DapiClientError::NoAvailableAddresses,
                        ),
                        retries: 0,
                        address: None,
                    }
                })
            }
        })
        .await
        .expect_err("no node answers at the SDK's protocol version");
        error.inner
    }

    /// Retrying such a request on other nodes does not help: the SDK's protocol version has to
    /// match its network's. The host gets a protocol error, not a network error.
    #[tokio::test]
    async fn should_report_a_request_every_node_answered_at_an_older_protocol_version_as_protocol_error(
    ) {
        let error = every_node_answered_at_an_older_protocol_version().await;

        assert_eq!(classify(error), DashSDKErrorCode::ProtocolError);
    }

    /// No node can help an SDK older than its network: the app has to update it. The host
    /// gets a protocol error whatever the verifier said about the answer it could not read.
    #[tokio::test]
    async fn should_report_a_request_no_node_could_answer_readably_on_a_newer_network_as_protocol_error(
    ) {
        let error = every_node_answered_in_a_form_of_a_newer_protocol_version().await;

        assert!(
            matches!(&error, dash_sdk::Error::Config(reason) if reason.contains("update the SDK")),
            "{error:?}"
        );
        assert_eq!(classify(error), DashSDKErrorCode::ProtocolError);
    }

    /// A failed CheckTx is one node's word: the host keeps the code that tells it not to
    /// submit the operation again, with Drive's text in the message.
    #[test]
    fn should_report_a_failed_check_tx_as_unconfirmed_with_drives_text() {
        use dash_sdk::dapi_grpc::tonic::metadata::MetadataValue;
        use dash_sdk::dapi_grpc::tonic::Status;
        use dash_sdk::dpp::platform_value::string_encoding::{encode, Encoding};
        use dash_sdk::dpp::platform_value::{platform_value, Value};

        let cbor = |value: Value| value.to_cbor_buffer().expect("encode CBOR");
        let info = encode(
            &cbor(platform_value!({ "message": "storage: identity: drive failed" })),
            Encoding::Base64,
        );
        let mut status = Status::internal("drive failed");
        status
            .metadata_mut()
            .insert("code", "13".parse().expect("header value"));
        status.metadata_mut().insert_bin(
            "drive-error-data-bin",
            MetadataValue::from_bytes(&cbor(platform_value!({ "code": 13, "message": info }))),
        );

        let error = dash_sdk::Error::from(DapiClientError::Transport(TransportError::Grpc(status)));
        let dash_sdk_error: DashSDKError = FFIError::SDKError(error).into();
        let message = unsafe {
            let m = std::ffi::CStr::from_ptr(dash_sdk_error.message)
                .to_string_lossy()
                .into_owned();
            let _ = CString::from_raw(dash_sdk_error.message);
            m
        };
        assert_eq!(
            dash_sdk_error.code,
            DashSDKErrorCode::StateTransitionResultUnconfirmed
        );
        assert!(
            message.ends_with("Drive internal error: storage: identity: drive failed"),
            "{message}"
        );
    }

    #[test]
    fn drive_internal_error_with_not_found_substring_maps_to_drive_internal_error() {
        // Drive emits messages like "data contract not found"; the Display form is
        // "Drive internal error: data contract not found …". Typed-variant matching
        // must take precedence over substring heuristics.
        let err = dash_sdk::Error::DriveInternalError("data contract not found 0x123".to_string());
        assert_eq!(classify(err), DashSDKErrorCode::DriveInternalError);
    }

    #[test]
    fn drive_internal_error_plain_maps_to_drive_internal_error() {
        let err = dash_sdk::Error::DriveInternalError("storage layer constraint".to_string());
        assert_eq!(classify(err), DashSDKErrorCode::DriveInternalError);
    }

    #[test]
    fn drive_internal_error_message_omits_redundant_variant_prefix() {
        let err = dash_sdk::Error::DriveInternalError("storage layer constraint".to_string());
        let dash_sdk_error: DashSDKError = FFIError::SDKError(err).into();
        let message = unsafe {
            let m = std::ffi::CStr::from_ptr(dash_sdk_error.message)
                .to_string_lossy()
                .into_owned();
            let _ = CString::from_raw(dash_sdk_error.message);
            m
        };
        assert_eq!(dash_sdk_error.code, DashSDKErrorCode::DriveInternalError);
        assert_eq!(message, "storage layer constraint");
    }

    fn grpc_error(status: dash_sdk::dapi_grpc::tonic::Status) -> dash_sdk::Error {
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(status)))
    }

    #[test]
    fn should_map_a_refused_request_to_the_callers_error_and_not_to_a_network_failure() {
        use dash_sdk::dapi_grpc::tonic::Status;

        // A list the contract does not keep: the request has to change
        assert_eq!(
            classify(grpc_error(Status::invalid_argument(
                "contract does not keep a suspension list"
            ))),
            DashSDKErrorCode::InvalidParameter
        );
    }

    #[test]
    fn should_keep_transport_failures_and_unproved_absences_as_network_errors() {
        use dash_sdk::dapi_grpc::tonic::Status;

        // A node's NotFound is its word, not a proof: NotFound is kept for a proved absence
        // (MissingDependency), so the node's status stays a network failure.
        for status in [
            Status::unavailable("node is down"),
            Status::deadline_exceeded("too slow"),
            Status::internal("boom"),
            Status::not_found("data contract not found"),
        ] {
            let code = status.code();
            assert_eq!(
                classify(grpc_error(status)),
                DashSDKErrorCode::NetworkError,
                "{code:?}"
            );
        }
        assert_eq!(
            classify(dash_sdk::Error::DapiClientError(
                DapiClientError::NoAvailableAddresses
            )),
            DashSDKErrorCode::NetworkError
        );
    }

    #[test]
    fn missing_dependency_maps_to_not_found_whatever_its_id_spells() {
        // A base58 id can spell words the substring fallbacks look for; a proved absence
        // stays NotFound rather than surfacing as a timeout or a network failure.
        for id in ["3dapiXk9", "7timeoutQ2", "connection8Zz", "DAPItimeout"] {
            let err =
                dash_sdk::Error::MissingDependency("DataContract".to_string(), id.to_string());
            assert_eq!(classify(err), DashSDKErrorCode::NotFound, "{id}");
        }
    }

    #[test]
    fn generic_not_found_still_maps_to_not_found() {
        let err = dash_sdk::Error::Generic("identity not found".to_string());
        assert_eq!(classify(err), DashSDKErrorCode::NotFound);
    }

    #[test]
    fn dapi_client_error_maps_to_network_error() {
        // The Display form is "Dapi client error: …", which matches none of the
        // substring heuristics ("DAPI"/"dapi"/"connection"/…). It must be
        // classified as NetworkError via the typed variant so a transient
        // transport failure (e.g. an evonode serving an expired TLS cert) does
        // not surface in the UI as a misleading "Internal Error".
        let err = dash_sdk::Error::DapiClientError(
            dash_sdk::dapi_client::DapiClientError::NoAvailableAddresses,
        );
        assert_eq!(classify(err), DashSDKErrorCode::NetworkError);
    }

    #[test]
    fn timeout_reached_maps_to_timeout() {
        let err = dash_sdk::Error::TimeoutReached(
            std::time::Duration::from_secs(8),
            "fetch protocol version upgrade state".to_string(),
        );
        assert_eq!(classify(err), DashSDKErrorCode::Timeout);
    }

    #[test]
    fn unclassified_error_maps_to_internal_error_without_balance_prefix() {
        // A proof-verification failure (e.g. from getDataContractHistory) matches
        // none of the substring heuristics and must fall through the catch-all.
        // It should be classified as InternalError and keep its original Display
        // verbatim — no copy-pasted "Failed to fetch balances:" prefix.
        let err = dash_sdk::Error::Generic(
            "Proof verification error: corrupted element for the historical contract".to_string(),
        );
        // The catch-all passes the SDK error's Display through unchanged.
        let expected = err.to_string();

        let dash_sdk_error: DashSDKError = FFIError::SDKError(err).into();
        let rendered = unsafe {
            let m = std::ffi::CStr::from_ptr(dash_sdk_error.message)
                .to_string_lossy()
                .into_owned();
            let _ = CString::from_raw(dash_sdk_error.message);
            m
        };

        assert_eq!(dash_sdk_error.code, DashSDKErrorCode::InternalError);
        assert_eq!(rendered, expected);
        assert!(!rendered.contains("Failed to fetch balances"));
    }

    mod consensus_code {
        use super::*;
        use dash_sdk::dapi_client::transport::TransportError;
        use dash_sdk::dapi_client::DapiClientError;
        use dash_sdk::dapi_grpc::platform::v0::{Proof, ResponseMetadata};
        use dash_sdk::dapi_grpc::tonic::metadata::{MetadataMap, MetadataValue};
        use dash_sdk::dapi_grpc::tonic::{Code, Status};
        use dash_sdk::dpp::consensus::basic::document::{
            DocumentPropertyConstraintViolatedError, PropertyConstraintViolation,
        };
        use dash_sdk::dpp::consensus::state::contract_moderation::ContractUserBannedError;
        use dash_sdk::dpp::consensus::ConsensusError;
        use dash_sdk::dpp::identity::PartialIdentity;
        use dash_sdk::dpp::platform_value::Identifier;
        use dash_sdk::dpp::serialization::PlatformSerializableWithPlatformVersion;
        use dash_sdk::dpp::state_transition::proof_result::StateTransitionProofResult;
        use dash_sdk::dpp::version::PlatformVersion;
        use dash_sdk::error::StateTransitionBroadcastError;
        use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
        use dash_sdk::platform::transition::broadcast::{
            RefusalStateAroundBlock, StateBeforeBlock,
        };

        use crate::consensus_detail::tests::refusal;
        use crate::{consensus_error_detail, dash_sdk_result_free, DashSDKResult};
        use dash_sdk::dpp::consensus::state::document::document_action_not_permitted_error::DocumentActionRefusal;
        use serde_json::Value;

        /// What a host reads from the error before freeing it.
        struct Converted {
            code: DashSDKErrorCode,
            message: String,
            consensus_code: u32,
            consensus_kind: DashSDKConsensusErrorKind,
            detail: Option<Value>,
            receipt: Option<Value>,
            state_around_block: Option<Value>,
        }

        fn convert(err: FFIError) -> Converted {
            let error: DashSDKError = err.into();
            let converted = Converted {
                code: error.code,
                message: unsafe { CStr::from_ptr(error.message) }
                    .to_string_lossy()
                    .into_owned(),
                consensus_code: error.consensus_code,
                consensus_kind: error.consensus_kind,
                detail: detail(&error),
                receipt: error
                    .refusal_receipt()
                    .map(|s| serde_json::from_slice(s.to_bytes()).unwrap()),
                state_around_block: error
                    .refusal_state_around_block()
                    .map(|s| serde_json::from_slice(s.to_bytes()).unwrap()),
            };
            unsafe { dash_sdk_error_free(Box::into_raw(Box::new(error))) };
            converted
        }

        fn detail(error: &DashSDKError) -> Option<Value> {
            error
                .consensus_detail()
                .map(|s| serde_json::from_slice(s.to_bytes()).unwrap())
        }

        #[test]
        fn should_carry_the_detail_wherever_the_refusal_reaches_the_sdk() {
            let verdict = refusal(0, "page", DocumentActionRefusal::FieldsNotGranted);
            let expected = consensus_error_detail(&verdict);
            for wrapped in [false, true] {
                for source in [
                    dash_sdk::Error::from(verdict.clone()),
                    refused_by_platform(&verdict),
                    failed_in_block(40156, Some(verdict.clone())),
                    dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(failed_in_block(
                        40156,
                        Some(verdict.clone()),
                    ))),
                ] {
                    let error = convert(if wrapped {
                        FFIError::sdk_call_failed("replace", source)
                    } else {
                        FFIError::SDKError(source)
                    });
                    assert_eq!(error.consensus_code, 40156);
                    assert_eq!(
                        error.consensus_kind,
                        DashSDKConsensusErrorKind::ConsensusErrorKindState
                    );
                    assert!(error.detail.is_some());
                    assert_eq!(error.detail, expected);
                }
            }
        }

        #[test]
        fn should_carry_no_detail_without_a_verdict() {
            let verdict = refusal(0, "page", DocumentActionRefusal::FieldsNotGranted);
            for (source, code) in [
                (failed_in_block(40156, None), 40156),
                (
                    dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(failed_in_block(
                        40156,
                        Some(verdict),
                    ))),
                    0,
                ),
                (refused_by_platform(&property_constraint_violated()), 10422),
                (
                    dash_sdk::Error::from(DapiClientError::Transport(TransportError::Grpc(
                        Status::unavailable("offline"),
                    ))),
                    0,
                ),
            ] {
                let error = convert(FFIError::SDKError(source));
                assert_eq!(error.consensus_code, code);
                assert_eq!(error.detail, None);
            }
        }

        mod consensus_detail_ownership {
            use super::*;

            #[test]
            fn should_free_an_error_with_a_detail_through_both_free_functions() {
                let verdict = refusal(0, "page", DocumentActionRefusal::FieldsNotGranted);
                let make = || {
                    DashSDKError::new(DashSDKErrorCode::ProtocolError, "refused".into())
                        .with_consensus(40156, Some(&verdict))
                };
                let error = make();
                assert!(error.consensus_detail().is_some());
                unsafe {
                    dash_sdk_error_free(Box::into_raw(Box::new(error)));
                    dash_sdk_error_free(std::ptr::null_mut());
                    let mut result = DashSDKResult::error(make());
                    dash_sdk_result_free(&mut result);
                    assert!(result.error.is_null());
                    dash_sdk_result_free(&mut result);
                }
            }

            #[test]
            fn should_replace_the_detail_when_an_error_is_stamped_again() {
                let a = refusal(0, "page", DocumentActionRefusal::FieldsNotGranted);
                let b = refusal(2, "post", DocumentActionRefusal::NotPermitted);
                let other = property_constraint_violated();
                let steps = [
                    (40156, Some(&a), 40156, Some(&a)),
                    (40156, Some(&b), 40156, Some(&b)),
                    (10422, Some(&other), 10422, None),
                    (40156, Some(&a), 40156, Some(&a)),
                    (40156, None, 40156, None),
                    (40156, Some(&b), 40156, Some(&b)),
                    (1, None, 40156, Some(&b)),
                ];
                for end in 1..=steps.len() {
                    let mut error =
                        DashSDKError::new(DashSDKErrorCode::ProtocolError, "refused".into());
                    for &(code, verdict, expected_code, expected) in &steps[..end] {
                        error = error.with_consensus(code, verdict);
                        assert_eq!(error.consensus_code, expected_code);
                        assert_eq!(
                            detail(&error),
                            expected.map(|e| consensus_error_detail(e).unwrap())
                        );
                    }
                    unsafe { dash_sdk_error_free(Box::into_raw(Box::new(error))) };
                }
            }
        }

        fn property_constraint_violated() -> ConsensusError {
            DocumentPropertyConstraintViolatedError::new(
                "post".to_string(),
                "rule 0".to_string(),
                PropertyConstraintViolation::NotMet,
            )
            .into()
        }

        fn contract_user_banned() -> ConsensusError {
            ContractUserBannedError::new(Identifier::new([1; 32]), Identifier::new([2; 32])).into()
        }

        /// What the SDK makes of DAPI refusing a transition at CheckTx: a gRPC
        /// status carrying the serialized consensus error in its metadata.
        fn refused_by_platform(consensus_error: &ConsensusError) -> dash_sdk::Error {
            let bytes = consensus_error
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .expect("serialize consensus error");
            let mut metadata = MetadataMap::new();
            metadata.insert_bin(
                "dash-serialized-consensus-error-bin",
                MetadataValue::from_bytes(&bytes),
            );
            let status =
                Status::with_metadata(Code::InvalidArgument, consensus_error.to_string(), metadata);
            dash_sdk::Error::from(DapiClientError::Transport(TransportError::Grpc(status)))
        }

        /// What the SDK makes of a transition Platform refused at block
        /// execution: the wait-for-result error, with or without the decoded
        /// consensus error it was sent with.
        fn failed_in_block(code: u32, cause: Option<ConsensusError>) -> dash_sdk::Error {
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code,
                message: "refused".to_string(),
                cause,
                receipt: None,
                state_around_block: None,
            })
        }

        #[test]
        fn should_carry_the_code_of_a_consensus_error_platform_refused_the_transition_with() {
            let refused = refused_by_platform(&property_constraint_violated());
            let expected_message = refused.to_string();

            let error = convert(FFIError::SDKError(refused));

            assert_eq!(error.consensus_code, 10422);
            assert_eq!(
                error.consensus_kind,
                DashSDKConsensusErrorKind::ConsensusErrorKindBasic
            );
            // The code and message hosts already read are the ones they read before.
            assert_eq!(error.code, DashSDKErrorCode::ProtocolError);
            assert_eq!(error.message, expected_message);
        }

        #[test]
        fn should_carry_the_code_of_a_state_error_platform_refused_the_transition_with() {
            let error = convert(FFIError::SDKError(refused_by_platform(
                &contract_user_banned(),
            )));

            assert_eq!(error.consensus_code, 41107);
            assert_eq!(
                error.consensus_kind,
                DashSDKConsensusErrorKind::ConsensusErrorKindState
            );
        }

        #[test]
        fn should_carry_the_code_through_the_message_of_the_call_that_failed() {
            let context = "Failed to mint token and wait";
            let stringified = FFIError::InternalError(format!(
                "{}: {}",
                context,
                refused_by_platform(&contract_user_banned())
            ));
            let before = convert(stringified);

            let error = convert(FFIError::sdk_call_failed(
                context,
                refused_by_platform(&contract_user_banned()),
            ));

            assert_eq!(error.consensus_code, 41107);
            assert_eq!(
                error.consensus_kind,
                DashSDKConsensusErrorKind::ConsensusErrorKindState
            );
            // Same code and text as the stringified error it replaces, which
            // carried no consensus code.
            assert_eq!(error.code, before.code);
            assert_eq!(error.message, before.message);
            assert_eq!(before.consensus_code, 0);
        }

        #[test]
        fn should_carry_the_code_of_a_transition_platform_refused_in_a_block() {
            let with_cause = convert(FFIError::SDKError(failed_in_block(
                41107,
                Some(contract_user_banned()),
            )));
            let without_cause = convert(FFIError::SDKError(failed_in_block(40132, None)));

            assert_eq!(with_cause.consensus_code, 41107);
            assert_eq!(
                with_cause.consensus_kind,
                DashSDKConsensusErrorKind::ConsensusErrorKindState
            );
            assert_eq!(without_cause.consensus_code, 40132);
            assert_eq!(
                without_cause.consensus_kind,
                DashSDKConsensusErrorKind::ConsensusErrorKindState
            );
        }

        #[test]
        fn should_name_the_family_of_a_code_from_its_range() {
            use DashSDKConsensusErrorKind as Kind;

            let families = [
                (10_000, Kind::ConsensusErrorKindBasic),
                (10_422, Kind::ConsensusErrorKindBasic),
                (19_999, Kind::ConsensusErrorKindBasic),
                (20_000, Kind::ConsensusErrorKindSignature),
                (20_002, Kind::ConsensusErrorKindSignature),
                (29_999, Kind::ConsensusErrorKindSignature),
                (30_000, Kind::ConsensusErrorKindFee),
                (39_999, Kind::ConsensusErrorKindFee),
                (40_000, Kind::ConsensusErrorKindState),
                (41_107, Kind::ConsensusErrorKindState),
                (49_999, Kind::ConsensusErrorKindState),
            ];
            for (code, kind) in families {
                let error = convert(FFIError::SDKError(failed_in_block(code, None)));
                assert_eq!(error.consensus_code, code);
                assert_eq!(error.consensus_kind, kind, "code {code}");
            }

            // A number outside the four families is no consensus code at all.
            for code in [0, 1, 16, 9_999, 50_000] {
                let error = convert(FFIError::SDKError(failed_in_block(code, None)));
                assert_eq!(error.consensus_code, 0, "code {code}");
                assert_eq!(
                    error.consensus_kind,
                    Kind::ConsensusErrorKindNone,
                    "code {code}"
                );
            }
        }

        #[test]
        fn should_carry_the_code_of_the_last_refusal_once_retries_ran_out() {
            let exhausted = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
                refused_by_platform(&property_constraint_violated()),
            ));

            let error = convert(FFIError::SDKError(exhausted));

            assert_eq!(error.consensus_code, 10422);
            assert_eq!(
                error.consensus_kind,
                DashSDKConsensusErrorKind::ConsensusErrorKindBasic
            );
        }

        #[test]
        fn should_report_no_consensus_code_for_a_failure_that_is_not_a_consensus_refusal() {
            let not_refusals = [
                FFIError::SDKError(dash_sdk::Error::Generic("boom".to_string())),
                // A wait-for-result failure with a gRPC status code (13, Internal).
                FFIError::SDKError(failed_in_block(13, None)),
                // The placeholder consensus error names no rule.
                FFIError::SDKError(dash_sdk::Error::from(ConsensusError::DefaultError)),
                FFIError::InternalError("boom".to_string()),
                FFIError::NullPointer,
            ];

            for not_refusal in not_refusals {
                let error = convert(not_refusal);
                assert_eq!(error.consensus_code, 0, "{}", error.message);
                assert_eq!(
                    error.consensus_kind,
                    DashSDKConsensusErrorKind::ConsensusErrorKindNone,
                    "{}",
                    error.message
                );
            }
        }

        /// The receipt of a refusal Platform charged for in block 42, code 41107.
        fn proved_refusal() -> StateTransitionBroadcastError {
            StateTransitionBroadcastError {
                code: 41107,
                message: "refused".to_string(),
                cause: Some(contract_user_banned()),
                receipt: Some(VerifiedTransactionReceipt {
                    block_height: 42,
                    code: 41107,
                    gas_used: 4_321,
                }),
                state_around_block: None,
            }
        }

        /// The JSON a refused batch writes its receipt as, which this error writes too.
        fn receipt_json() -> Value {
            serde_json::json!({"block_height": 42, "code": 41107, "gas_used": 4_321})
        }

        /// A settled refusal reaches the host with its consensus code and, beside it, the
        /// receipt the SDK verified, whichever wrapper the call used.
        #[test]
        fn should_write_out_the_receipt_of_a_settled_refusal_beside_its_consensus_code() {
            for contextual in [false, true] {
                let source = dash_sdk::Error::StateTransitionBroadcastError(proved_refusal());
                let error = convert(if contextual {
                    FFIError::sdk_call_failed("Failed to put data contract and wait", source)
                } else {
                    FFIError::SDKError(source)
                });

                assert_eq!(error.consensus_code, 41107);
                assert_ne!(
                    error.code,
                    DashSDKErrorCode::StateTransitionResultUnconfirmed
                );
                assert_eq!(error.receipt, Some(receipt_json()), "{}", error.message);
            }
        }

        /// An unconfirmed refusal keeps its code and carries no consensus verdict; the receipt
        /// the SDK verified is written beside it all the same, and freed with the error by both
        /// free functions.
        #[test]
        fn should_write_out_the_receipt_of_an_unconfirmed_refusal_without_a_verdict() {
            for retry_envelope in [false, true] {
                let mut source = dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                    dash_sdk::Error::StateTransitionBroadcastError(proved_refusal()),
                ));
                if retry_envelope {
                    source = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(source));
                }
                let error = convert(FFIError::SDKError(source));

                assert_eq!(
                    error.code,
                    DashSDKErrorCode::StateTransitionResultUnconfirmed
                );
                assert_eq!(error.consensus_code, 0);
                assert_eq!(error.receipt, Some(receipt_json()));
            }

            let source = dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                dash_sdk::Error::StateTransitionBroadcastError(proved_refusal()),
            ));
            let mut result = DashSDKResult::error(
                FFIError::sdk_call_failed("Failed to transfer credits and wait", source).into(),
            );
            let receipt = unsafe { &*result.error }
                .refusal_receipt()
                .map(|s| serde_json::from_slice::<Value>(s.to_bytes()).unwrap());
            assert_eq!(receipt, Some(receipt_json()));
            unsafe {
                dash_sdk_result_free(&mut result);
                assert!(result.error.is_null());
                dash_sdk_result_free(&mut result);
            }
        }

        /// No receipt is written for an error the SDK verified none for.
        #[test]
        fn should_write_out_no_receipt_for_an_error_without_one() {
            for no_receipt in [
                FFIError::SDKError(failed_in_block(41107, Some(contract_user_banned()))),
                FFIError::SDKError(dash_sdk::Error::Generic("boom".to_string())),
                FFIError::InternalError("boom".to_string()),
            ] {
                let error = convert(no_receipt);
                assert_eq!(error.receipt, None, "{}", error.message);
            }
        }

        /// The banned user's balance at block `height`, as one side of the pair is read.
        fn side_at(height: u64, balance: u64) -> StateBeforeBlock {
            StateBeforeBlock {
                state: StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
                    id: Identifier::from([3; 32]),
                    loaded_public_keys: Default::default(),
                    balance: Some(balance),
                    revision: Some(2),
                    not_found_public_keys: Default::default(),
                }),
                owner_balance: None,
                metadata: ResponseMetadata {
                    height,
                    protocol_version: 16,
                    chain_id: "c".to_string(),
                    ..Default::default()
                },
                proof: Proof::default(),
            }
        }

        /// [`proved_refusal`] with the state around its block 42.
        fn proved_refusal_with_pair() -> StateTransitionBroadcastError {
            StateTransitionBroadcastError {
                state_around_block: Some(Box::new(RefusalStateAroundBlock {
                    before: side_at(41, 10_000),
                    after: side_at(42, 5_679),
                })),
                ..proved_refusal()
            }
        }

        /// Each side as the state before a block is written: its verified shape, here an
        /// identity, with its own block's metadata.
        fn assert_pair_json(pair: &Value) {
            for (side, height, balance) in [("before", 41, 10_000), ("after", 42, 5_679)] {
                let side = &pair[side];
                assert_eq!(side["type"], "verified_identity", "{pair}");
                assert_eq!(side["tag"], 4);
                assert_eq!(side["identity"]["balance"], balance);
                assert_eq!(side["identity"]["revision"], 2);
                assert_eq!(
                    side["identity"]["identity_id"],
                    Identifier::from([3; 32]).to_string(
                        dash_sdk::dpp::platform_value::string_encoding::Encoding::Base58
                    )
                );
                assert_eq!(side["owner_balance"], Value::Null);
                assert_eq!(side["metadata"]["height"], height);
                assert_eq!(side["metadata"]["protocol_version"], 16);
            }
            assert_eq!(pair.as_object().map(|pair| pair.len()), Some(2), "{pair}");
        }

        /// The state around a refusal's block is written beside its receipt, on a settled
        /// refusal and on an unconfirmed one alike, whichever wrapper the call used, and is
        /// freed with the error.
        #[test]
        fn should_write_out_the_state_around_the_block_beside_the_receipt_of_a_refusal() {
            for contextual in [false, true] {
                let source =
                    dash_sdk::Error::StateTransitionBroadcastError(proved_refusal_with_pair());
                let error = convert(if contextual {
                    FFIError::sdk_call_failed("Failed to update identity and wait", source)
                } else {
                    FFIError::SDKError(source)
                });

                assert_eq!(error.consensus_code, 41107);
                assert_eq!(error.receipt, Some(receipt_json()));
                assert_pair_json(error.state_around_block.as_ref().expect("the pair"));
            }

            for retry_envelope in [false, true] {
                let mut source = dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                    dash_sdk::Error::StateTransitionBroadcastError(proved_refusal_with_pair()),
                ));
                if retry_envelope {
                    source = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(source));
                }
                let error = convert(FFIError::SDKError(source));

                assert_eq!(
                    error.code,
                    DashSDKErrorCode::StateTransitionResultUnconfirmed
                );
                assert_eq!(error.consensus_code, 0);
                assert_eq!(error.receipt, Some(receipt_json()));
                assert_pair_json(error.state_around_block.as_ref().expect("the pair"));
            }

            let mut result = DashSDKResult::error(
                FFIError::sdk_call_failed(
                    "Failed to transfer credits and wait",
                    dash_sdk::Error::StateTransitionBroadcastError(proved_refusal_with_pair()),
                )
                .into(),
            );
            assert!(unsafe { &*result.error }
                .refusal_state_around_block()
                .is_some());
            unsafe {
                dash_sdk_result_free(&mut result);
                assert!(result.error.is_null());
            }
        }

        /// No pair is written for a refusal whose answer carried none, nor for any other error.
        #[test]
        fn should_write_out_no_state_around_the_block_for_an_error_without_one() {
            for no_pair in [
                FFIError::SDKError(dash_sdk::Error::StateTransitionBroadcastError(
                    proved_refusal(),
                )),
                FFIError::SDKError(failed_in_block(41107, Some(contract_user_banned()))),
                FFIError::SDKError(dash_sdk::Error::Generic("boom".to_string())),
                FFIError::InternalError("boom".to_string()),
            ] {
                let error = convert(no_pair);
                assert_eq!(error.state_around_block, None, "{}", error.message);
            }
        }
    }
}
