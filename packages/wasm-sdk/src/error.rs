use crate::state_transitions::wait_result::{
    BatchErrorWasm, RefusalStateAroundBlockWasm, VerifiedTransactionReceiptWasm,
};
use dash_sdk::dpp::ProtocolError;
use dash_sdk::error::SDK_AHEAD_OF_NETWORK_ADVICE;
use dash_sdk::platform::encrypted_for::EncryptedForError;
use dash_sdk::platform::identity_keys::IdentityCreateKeysError;
use dash_sdk::platform::transition::broadcast::RefusalStateAroundBlock;
use dash_sdk::{error::StateTransitionBroadcastError, Error as SdkError};
use rs_dapi_client::CanRetry;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_dpp2::consensus_error::DocumentActionNotPermittedWasm;
use wasm_dpp2::error::{consensus_error_code, WasmDppError};

/// Structured error surfaced to JS consumers
#[wasm_bindgen]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WasmSdkErrorKind {
    // SDK error kinds
    Config,
    Drive,
    DriveProofError,
    Protocol,
    Proof,
    InvalidProvedResponse,
    ExecutionNotProved,
    DapiClientError,
    DapiMocksError,
    CoreError,
    MerkleBlockError,
    CoreClientError,
    /// Something the request needs is missing, such as a data contract the network proves it
    /// does not have, or one its answer is verified with and the SDK does not hold. The message
    /// names it by its id. No node is at fault.
    MissingDependency,
    TotalCreditsNotFound,
    EpochNotFound,
    TimeoutReached,
    AlreadyExists,
    InvalidCreditTransfer,
    Generic,
    ContextProviderError,
    Cancelled,
    StaleNode,
    StateTransitionBroadcastError,
    NonceOverflow,
    IdentityNonceNotFound,
    DriveInternalError,

    // Local helper kinds
    /// An argument is invalid, including a query no node can answer as the requested result.
    InvalidArgument,
    SerializationError,
    NotFound,
    /// Surface-stable scaffolded API that hasn't been wired through
    /// the wasm-sdk layer yet. JS callers can branch on this kind
    /// (vs `Generic`) to detect "the API exists but execution waits
    /// on a follow-up" without parsing the message.
    NotImplemented,
    /// An `encryptedFor` property did not decrypt: the keys are not the ones it was encrypted
    /// with, or the bytes are corrupt.
    DecryptionFailed,
    /// No key of an identity can serve as the recipient or sender key of an `encryptedFor`
    /// property: none meets the schema's `keyRequirements`, or the private key given is not
    /// one of the identity's keys.
    EncryptionKeyNotFound,
    /// The query uses a feature that not every node of the network serves yet, so the SDK
    /// did not send it. It works once the network has activated the protocol version that
    /// added the feature; retrying sooner does not help, unless the error is retriable: the
    /// SDK could not learn the network's version, which may serve the query already.
    ProtocolVersionNotActive,
    /// A data contract is not whole at the protocol version it is written or registered at: a
    /// reader of its bytes there would hold another contract. The message names the part.
    /// Use a protocol version that carries it whole, or call the contract's `rebuildAt` first.
    DataContractNotWhole,
    /// The data contract the SDK read a document with is out of date: the document holds
    /// properties the SDK's copy of the contract does not know. Fetch the
    /// contract again (`contracts.fetch`), then repeat the request. No node is at fault.
    StaleDataContract,
}

/// Structured error surfaced to JS consumers
#[wasm_bindgen]
#[derive(thiserror::Error, Debug, Clone)]
#[error("{message}")]
pub struct WasmSdkError {
    kind: WasmSdkErrorKind,
    message: String,
    /// The consensus error code (`10422`, `40132`, ...) when the error is a consensus error,
    /// whether Platform refused the transition or the SDK caught it before broadcast; `-1`
    /// otherwise.
    code: i32,
    /// Indicates if the operation can be retried safely.
    is_retriable: bool,
    witnesses_forbidden: bool,
    batch_error: Option<BatchErrorWasm>,
    /// What a permissions refusal (code 40156) says, when its consensus error came with it.
    document_action_not_permitted: Option<Box<DocumentActionNotPermittedWasm>>,
    /// The verified receipt of the refusal the SDK error reported (`Error::refusal_receipt`).
    refusal_receipt: Option<VerifiedTransactionReceiptWasm>,
    /// The verified state around that receipt's block (`Error::refusal_state_around_block`),
    /// kept as the SDK returned it and converted for JavaScript when it is read.
    refusal_state_around_block: Option<Box<RefusalStateAroundBlock>>,
    /// Whether the SDK left the outcome unconfirmed
    /// (`Error::is_state_transition_result_unconfirmed`).
    result_unconfirmed: bool,
}

// wasm-bindgen getters defined below in the second impl block

/// Who sent the transition whose result a wait reports, which decides only the message its
/// failure carries ([`WasmSdkError::wait_failed`]).
#[derive(Clone, Copy)]
enum SentBy {
    /// The call broadcast the transition and waited for it.
    ThisCall,
    /// An earlier call broadcast it; this one only waits.
    EarlierCall,
}

impl WasmSdkError {
    /// The error a call that broadcasts a transition and waits for its result ends with
    /// ([`Self::wait_failed`]).
    pub(crate) fn broadcast_and_wait(error: SdkError) -> Self {
        Self::wait_failed(error, SentBy::ThisCall)
    }

    /// The error a wait for a transition broadcast in an earlier call ends with: the same as a
    /// call that broadcasts and waits gives for the same answer, but for its message
    /// ([`Self::wait_failed`]), so a JavaScript caller gets one error whichever way it sent.
    pub(crate) fn wait_after_send(error: SdkError) -> Self {
        Self::wait_failed(error, SentBy::EarlierCall)
    }

    /// The one conversion of a wait's failure, whoever sent the transition. A refusal, settled or
    /// left unconfirmed by the SDK, keeps the refusal's own kind and code with the typed cause, and
    /// says whether the outcome is unconfirmed (`isResultUnconfirmed`); the receipt, the state
    /// around the block, the document-action detail and the witnesses flag are read before the
    /// cause is unwrapped. It is never retriable: a refusal is not undone by sending again, and an
    /// unconfirmed outcome is to be reconciled first, whether this call sent the transition or an
    /// earlier one did.
    ///
    /// Only the message differs. A call that broadcasts and waits names the phase that failed.
    /// A wait after a separate send did not broadcast, so it keeps the message `?` gives the
    /// error: a settled refusal's own text, or the SDK's own words on an unconfirmed outcome,
    /// which say that a node may hold the transition; its failures that are no refusal keep the
    /// whole conversion `?` gives them. One of those differs between the two in more than its
    /// message: the SDK's `ExecutionNotProved` for a strict wait's refusal that no receipt proves
    /// is marked unconfirmed only for the call that sent the transition, so `isResultUnconfirmed`
    /// is true from a call that broadcasts and waits and false from a wait after a separate send.
    fn wait_failed(error: SdkError, sent_by: SentBy) -> Self {
        let witnesses_forbidden = error.is_witnesses_forbidden();
        // Read before the cause is unwrapped, like the verdict below: the cause alone no longer
        // says that the outcome is unconfirmed
        let refusal_receipt = error.refusal_receipt().copied().map(Into::into);
        // The state around the refusal's block is not read here: the cause carries it, and its
        // own conversion below moves or copies it once
        let result_unconfirmed = error.is_state_transition_result_unconfirmed();
        // Read before the cause is unwrapped: an unconfirmed result carries no verdict
        // (`SdkError::consensus_error`), whatever its last node reported
        let document_action_not_permitted = error
            .consensus_error()
            .and_then(DocumentActionNotPermittedWasm::of)
            .map(Box::new);
        // The message `?` gives a refusal or the unconfirmed envelope around one, read before
        // the cause is unwrapped
        let message_of_wait = match (sent_by, &error) {
            (SentBy::ThisCall, _) => None,
            (SentBy::EarlierCall, SdkError::StateTransitionBroadcastError(refusal)) => {
                Some(refusal.to_string())
            }
            (SentBy::EarlierCall, error) => Some(error.to_string()),
        };
        let cause = match error {
            SdkError::StateTransitionResultUnconfirmed(cause) => *cause,
            error @ SdkError::StateTransitionBroadcastError(_) => error,
            error => {
                return match sent_by {
                    SentBy::ThisCall => Self::with_context("Failed to broadcast", error),
                    SentBy::EarlierCall => Self::from(error),
                }
            }
        };
        let mut error = match message_of_wait {
            Some(message) => Self {
                message,
                ..cause.into()
            },
            None => {
                // No node is known to hold a transition whose CheckTx failed, so nothing was
                // waited for
                let context = if matches!(cause, SdkError::DriveCheckTxFailed(_)) {
                    "Drive failed to check the state transition, which may still execute: reconcile it before submitting another"
                } else {
                    "Failed to wait for state transition result: broadcast accepted or possibly delivered"
                };
                Self::with_context(context, cause)
            }
        };
        error.is_retriable = false;
        error.witnesses_forbidden = witnesses_forbidden;
        error.document_action_not_permitted = document_action_not_permitted;
        error.refusal_receipt = refusal_receipt;
        error.result_unconfirmed = result_unconfirmed;
        error
    }

    pub(crate) fn batch(error: BatchErrorWasm) -> Self {
        let consensus_error = error.refusal().and_then(|r| r.consensus_error());
        let code = consensus_error.as_ref().map(|e| e.code() as i32);
        Self {
            batch_error: Some(error.clone()),
            document_action_not_permitted: consensus_error
                .and_then(|e| e.document_action_not_permitted())
                .map(Box::new),
            ..Self::new(
                WasmSdkErrorKind::StateTransitionBroadcastError,
                error.message(),
                code,
                false,
            )
        }
    }

    fn new<M: Into<String>>(
        kind: WasmSdkErrorKind,
        message: M,
        code: Option<i32>,
        is_retriable: bool,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            code: code.unwrap_or(-1),
            is_retriable,
            witnesses_forbidden: false,
            batch_error: None,
            document_action_not_permitted: None,
            refusal_receipt: None,
            refusal_state_around_block: None,
            result_unconfirmed: false,
        }
    }

    /// Converts `err` as `?` would, keeping its kind, consensus code and whether it can be
    /// retried, under the message `"{context}: {err}"`, with the SDK's advice for a protocol
    /// version set ahead of the network replaced as `?` replaces it.
    pub(crate) fn with_context<E>(context: &str, err: E) -> Self
    where
        E: std::fmt::Display + Into<Self>,
    {
        let message = with_javascript_version_advice(format!("{context}: {err}"));
        Self {
            message,
            ..err.into()
        }
    }

    pub(crate) fn generic(message: impl Into<String>) -> Self {
        Self::new(WasmSdkErrorKind::Generic, message, None, false)
    }

    pub(crate) fn fallback_persistence(message: String) -> Self {
        Self::new(WasmSdkErrorKind::Generic, message, None, true)
    }

    pub(crate) fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(WasmSdkErrorKind::InvalidArgument, message, None, false)
    }

    pub(crate) fn serialization(message: impl Into<String>) -> Self {
        Self::new(WasmSdkErrorKind::SerializationError, message, None, false)
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(WasmSdkErrorKind::NotFound, message, None, false)
    }

    /// Construct a [`WasmSdkErrorKind::NotImplemented`] error for a
    /// scaffolded API. `api_name` is the JS-facing method name (e.g.
    /// `"getDocumentsAverage"`) — keep the message short so JS callers
    /// can branch on `kind` rather than message-match.
    ///
    /// `#[allow(dead_code)]` because all the previously-scaffolded
    /// SUM/AVG bindings now have real implementations; kept as a
    /// constructor for future scaffolded APIs so the
    /// `WasmSdkErrorKind::NotImplemented` variant (still serialized
    /// in [`WasmSdkErrorKind::Display`] at the bottom of this file)
    /// has a single canonical construction site.
    #[allow(dead_code)]
    pub(crate) fn not_implemented(api_name: impl Into<String>) -> Self {
        let api = api_name.into();
        Self::new(
            WasmSdkErrorKind::NotImplemented,
            format!(
                "{api}: scaffolded API not yet wired through the wasm-sdk \
                 layer. The rs-drive primitives are available; plumbing them \
                 up to the browser-facing API is the pending SDK fan-out \
                 follow-up."
            ),
            None,
            false,
        )
    }
}

impl From<dash_sdk::dash_platform_queries::Error> for WasmSdkError {
    fn from(err: dash_sdk::dash_platform_queries::Error) -> Self {
        // Route through the SDK's own conversion so the transport-free query
        // core's errors keep the exact mapping they had when they were
        // `SdkError` variants.
        SdkError::from(err).into()
    }
}

impl From<SdkError> for WasmSdkError {
    fn from(err: SdkError) -> Self {
        use SdkError::*;
        // A trusted source outage is transient for the app, independently
        // of the SDK's node-health retryability, even after retry exhaustion.
        let retriable = err.can_retry() || err.is_quorum_source_unavailable();
        let witnesses_forbidden = err.is_witnesses_forbidden();
        // A bare refusal carries its receipt and the state around its block through
        // `From<StateTransitionBroadcastError>`, which moves the pair; the unconfirmed and
        // retry-exhaustion envelopes around one are not converted through it, so both are read
        // through them here, with the SDK's own accessors, and the pair is copied once
        let refusal_receipt = err.refusal_receipt().copied().map(Into::into);
        let enveloped_state_around_block = match &err {
            StateTransitionBroadcastError(_) => None,
            err => err.refusal_state_around_block().cloned().map(Box::new),
        };
        let result_unconfirmed = err.is_state_transition_result_unconfirmed();
        let mut error = match err {
            AlreadyExists(msg) => Self::new(WasmSdkErrorKind::AlreadyExists, msg, None, retriable),
            Config(msg) => Self::new(
                WasmSdkErrorKind::Config,
                with_javascript_version_advice(msg),
                None,
                retriable,
            ),
            // The request has to change: no node answers it as the requested result type.
            InvalidRequest(msg) => {
                Self::new(WasmSdkErrorKind::InvalidArgument, msg, None, retriable)
            }
            // The app fetches the contract again; the same request alone fails the same way.
            error @ StaleDataContract { .. } => Self::new(
                WasmSdkErrorKind::StaleDataContract,
                error.to_string(),
                None,
                retriable,
            ),
            Drive(e) => Self::new(WasmSdkErrorKind::Drive, e.to_string(), None, retriable),
            DriveProofError(e, _proof, _block_info) => Self::new(
                WasmSdkErrorKind::DriveProofError,
                e.to_string(),
                None,
                retriable,
            ),
            Protocol(e) => Self {
                is_retriable: retriable,
                ..e.into()
            },
            Proof(e) => Self::new(WasmSdkErrorKind::Proof, e.to_string(), None, retriable),
            // The transition may have executed. Never retry a combined
            // broadcast automatically when the wait lacks evidence.
            ExecutionNotProved(msg) => {
                Self::new(WasmSdkErrorKind::ExecutionNotProved, msg, None, false)
            }
            // The SDK's own text: it says that a node may have received the transition
            // and that the cause is only the last error.
            StateTransitionResultUnconfirmed(source) => {
                // A failed CheckTx leaves nothing to wait for, so the calls that put and wait
                // report it as `broadcast_and_wait` does
                let kind = if matches!(*source, DriveCheckTxFailed(_)) {
                    WasmSdkErrorKind::DriveInternalError
                } else {
                    WasmSdkErrorKind::Generic
                };
                Self::new(
                    kind,
                    StateTransitionResultUnconfirmed(source).to_string(),
                    None,
                    false,
                )
            }
            InvalidProvedResponse(msg) => Self::new(
                WasmSdkErrorKind::InvalidProvedResponse,
                msg,
                None,
                retriable,
            ),
            DapiClientError(e) => Self::new(
                WasmSdkErrorKind::DapiClientError,
                e.to_string(),
                None,
                retriable,
            ),
            DapiMocksError(e) => Self::new(
                WasmSdkErrorKind::DapiMocksError,
                e.to_string(),
                None,
                retriable,
            ),
            CoreError(e) => Self::new(WasmSdkErrorKind::CoreError, e.to_string(), None, retriable),
            MerkleBlockError(e) => Self::new(
                WasmSdkErrorKind::MerkleBlockError,
                e.to_string(),
                None,
                retriable,
            ),
            CoreClientError(e) => Self::new(
                WasmSdkErrorKind::CoreClientError,
                e.to_string(),
                None,
                retriable,
            ),
            MissingDependency(kind, id) => Self::new(
                WasmSdkErrorKind::MissingDependency,
                format!("Required {} not found: {}", kind, id),
                None,
                retriable,
            ),
            InvalidCreditTransfer(msg) => Self::new(
                WasmSdkErrorKind::InvalidCreditTransfer,
                msg,
                None,
                retriable,
            ),
            TotalCreditsNotFound => Self::new(
                WasmSdkErrorKind::TotalCreditsNotFound,
                "Total credits in Platform are not found; it should never happen".to_string(),
                None,
                retriable,
            ),
            EpochNotFound => Self::new(
                WasmSdkErrorKind::EpochNotFound,
                "No epoch found on Platform; it should never happen".to_string(),
                None,
                retriable,
            ),
            TimeoutReached(duration, msg) => Self::new(
                WasmSdkErrorKind::TimeoutReached,
                format!(
                    "SDK operation timeout {} secs reached: {}",
                    duration.as_secs(),
                    msg
                ),
                None,
                retriable,
            ),
            Generic(msg) => Self::new(WasmSdkErrorKind::Generic, msg, None, retriable),
            // The app gives the SDK the contracts the message names (`contracts.fetch`).
            ContextProviderError(
                e @ dash_sdk::error::ContextProviderError::DataContractsNotHeld { .. },
            ) => Self::new(
                WasmSdkErrorKind::MissingDependency,
                e.to_string(),
                None,
                retriable,
            ),
            ContextProviderError(e) => Self::new(
                WasmSdkErrorKind::ContextProviderError,
                e.to_string(),
                None,
                retriable,
            ),
            Cancelled(msg) => Self::new(WasmSdkErrorKind::Cancelled, msg, None, retriable),
            StaleNode(e) => Self::new(WasmSdkErrorKind::StaleNode, e.to_string(), None, retriable),
            StateTransitionBroadcastError(e) => WasmSdkError::from(e),
            NonceOverflow(nonce) => Self::new(
                WasmSdkErrorKind::NonceOverflow,
                format!(
                    "Identity nonce overflow: nonce has reached the maximum value ({})",
                    nonce
                ),
                None,
                false,
            ),
            IdentityNonceNotFound(msg) => {
                Self::new(WasmSdkErrorKind::IdentityNonceNotFound, msg, None, true)
            }
            DriveInternalError(msg) => {
                Self::new(WasmSdkErrorKind::DriveInternalError, msg, None, retriable)
            }
            // The transition may still execute, so it is never retried as a new one
            DriveCheckTxFailed(msg) => {
                Self::new(WasmSdkErrorKind::DriveInternalError, msg, None, false)
            }
            NoAvailableAddressesToRetry(inner) => Self::new(
                WasmSdkErrorKind::DapiClientError,
                format!("no available addresses to retry, last error: {}", inner),
                None,
                retriable,
            ),
            EncryptedFor(e) => e.into(),
            error @ ProtocolVersionNotActive { .. } => {
                // The SDK's message names what is missing; a failed query for the network's
                // version is its source, and JS sees only the message. The refusal holds
                // until the network activates the version, unless that query failed for a
                // reason that can pass: then the network may serve the request already, and
                // the app may retry.
                let retriable = error.is_transient_protocol_version_refusal();
                let message = match std::error::Error::source(&error) {
                    Some(cause) => format!("{error}: {cause}"),
                    None => error.to_string(),
                };
                Self::new(
                    WasmSdkErrorKind::ProtocolVersionNotActive,
                    message,
                    None,
                    retriable,
                )
            }
        };
        error.witnesses_forbidden = witnesses_forbidden;
        error.refusal_receipt = refusal_receipt;
        if enveloped_state_around_block.is_some() {
            error.refusal_state_around_block = enveloped_state_around_block;
        }
        error.result_unconfirmed = result_unconfirmed;
        error
    }
}

/// What a JavaScript app does about an SDK set ahead of its network: it sets the protocol
/// version with the `version` option, not with the Rust builder method the SDK's own advice
/// names.
const SDK_AHEAD_OF_NETWORK_JAVASCRIPT_ADVICE: &str = "if the `version` option (`withVersion` \
     on the builder) set the SDK ahead of its network, omit it so the SDK follows the \
     network's protocol version, or set it to the network's protocol version";

/// A configuration error's message, with the SDK's advice for a protocol version set ahead
/// of the network replaced by the advice that names the JavaScript option.
fn with_javascript_version_advice(message: String) -> String {
    match message.strip_suffix(SDK_AHEAD_OF_NETWORK_ADVICE) {
        Some(diagnosis) => format!("{diagnosis}{SDK_AHEAD_OF_NETWORK_JAVASCRIPT_ADVICE}"),
        None => message,
    }
}

impl From<EncryptedForError> for WasmSdkError {
    fn from(err: EncryptedForError) -> Self {
        let kind = match err {
            EncryptedForError::DecryptionFailed => WasmSdkErrorKind::DecryptionFailed,
            EncryptedForError::NoSuitableKey { .. } => WasmSdkErrorKind::EncryptionKeyNotFound,
            _ => WasmSdkErrorKind::InvalidArgument,
        };
        Self::new(kind, err.to_string(), None, false)
    }
}
impl From<IdentityCreateKeysError> for WasmSdkError {
    fn from(err: IdentityCreateKeysError) -> Self {
        match err {
            // The network could not be asked: the SDK error keeps its kind, so a caller can tell
            // a retriable failure from keys Platform refuses.
            IdentityCreateKeysError::NetworkVersion(error) => Self::with_context(
                "could not prove the network's protocol version to check the identity keys",
                *error,
            ),
            // Platform's refusal, with the code of the consensus error it would give.
            IdentityCreateKeysError::Refused { network, error } => Self::with_context(
                &format!("Platform at protocol version {network} would refuse these identity keys"),
                ProtocolError::ConsensusError(error),
            ),
            IdentityCreateKeysError::Check(error) => {
                Self::with_context("could not check the identity keys", *error)
            }
            // Not the keys: this SDK is older than the network.
            unknown @ IdentityCreateKeysError::UnknownProtocolVersion { .. } => {
                Self::new(WasmSdkErrorKind::Config, unknown.to_string(), None, false)
            }
            refused @ (IdentityCreateKeysError::NotActive { .. }
            | IdentityCreateKeysError::DisabledKey { .. }) => {
                Self::invalid_argument(refused.to_string())
            }
        }
    }
}

/// The kind of a protocol error, whichever way it reaches JS: on its own, or carried by an
/// SDK error.
fn protocol_error_kind(error: &ProtocolError) -> WasmSdkErrorKind {
    match error {
        ProtocolError::DataContractNotWholeError(_) => WasmSdkErrorKind::DataContractNotWhole,
        _ => WasmSdkErrorKind::Protocol,
    }
}

impl From<ProtocolError> for WasmSdkError {
    fn from(err: ProtocolError) -> Self {
        let code = consensus_error_code(&err);
        let document_action_not_permitted = match &err {
            ProtocolError::ConsensusError(error) => DocumentActionNotPermittedWasm::of(error),
            _ => None,
        };
        Self {
            document_action_not_permitted: document_action_not_permitted.map(Box::new),
            ..Self::new(protocol_error_kind(&err), err.to_string(), code, false)
        }
    }
}

/// The refusal as JavaScript sees it, with its receipt and the state around the receipt's block
/// when the SDK verified them (`StateTransitionBroadcastError::receipt`,
/// `StateTransitionBroadcastError::state_around_block`).
impl From<StateTransitionBroadcastError> for WasmSdkError {
    fn from(err: StateTransitionBroadcastError) -> Self {
        let message = err.to_string();
        Self {
            document_action_not_permitted: err
                .cause
                .as_ref()
                .and_then(DocumentActionNotPermittedWasm::of)
                .map(Box::new),
            refusal_receipt: err.receipt.map(Into::into),
            refusal_state_around_block: err.state_around_block,
            ..Self::new(
                WasmSdkErrorKind::StateTransitionBroadcastError,
                message,
                Some(err.code as i32),
                false,
            )
        }
    }
}

impl From<WasmDppError> for WasmSdkError {
    fn from(err: WasmDppError) -> Self {
        use wasm_dpp2::error::WasmDppErrorKind;
        // Map WasmDppError kind to appropriate WasmSdkError kind
        let kind = match err.kind() {
            WasmDppErrorKind::Protocol => WasmSdkErrorKind::Protocol,
            WasmDppErrorKind::InvalidArgument => WasmSdkErrorKind::InvalidArgument,
            WasmDppErrorKind::Serialization => WasmSdkErrorKind::SerializationError,
            WasmDppErrorKind::Conversion => WasmSdkErrorKind::SerializationError,
            WasmDppErrorKind::Generic => WasmSdkErrorKind::Generic,
            WasmDppErrorKind::DataContractNotWhole => WasmSdkErrorKind::DataContractNotWhole,
        };
        Self {
            kind,
            message: err.to_string(),
            code: err.code(),
            is_retriable: false,
            witnesses_forbidden: false,
            batch_error: None,
            document_action_not_permitted: None,
            refusal_receipt: None,
            refusal_state_around_block: None,
            result_unconfirmed: false,
        }
    }
}

#[wasm_bindgen]
impl WasmSdkError {
    /// Details when a generic affected-state wait returned a batch refusal.
    #[wasm_bindgen(getter = batchError)]
    pub fn batch_error(&self) -> Option<BatchErrorWasm> {
        self.batch_error.clone()
    }

    /// Error kind (enum)
    #[wasm_bindgen(getter)]
    pub fn kind(&self) -> WasmSdkErrorKind {
        self.kind
    }

    /// Backwards-compatible name string for the kind
    #[wasm_bindgen(getter)]
    pub fn name(&self) -> String {
        use WasmSdkErrorKind as K;
        match self.kind {
            K::Config => "Config",
            K::Drive => "Drive",
            K::DriveProofError => "DriveProofError",
            K::Protocol => "Protocol",
            K::Proof => "Proof",
            K::InvalidProvedResponse => "InvalidProvedResponse",
            K::ExecutionNotProved => "ExecutionNotProved",
            K::DapiClientError => "DapiClientError",
            K::DapiMocksError => "DapiMocksError",
            K::CoreError => "CoreError",
            K::MerkleBlockError => "MerkleBlockError",
            K::CoreClientError => "CoreClientError",
            K::MissingDependency => "MissingDependency",
            K::TotalCreditsNotFound => "TotalCreditsNotFound",
            K::EpochNotFound => "EpochNotFound",
            K::TimeoutReached => "TimeoutReached",
            K::AlreadyExists => "AlreadyExists",
            K::InvalidCreditTransfer => "InvalidCreditTransfer",
            K::Generic => "Generic",
            K::ContextProviderError => "ContextProviderError",
            K::Cancelled => "Cancelled",
            K::StaleNode => "StaleNode",
            K::StateTransitionBroadcastError => "StateTransitionBroadcastError",
            K::NonceOverflow => "NonceOverflow",
            K::IdentityNonceNotFound => "IdentityNonceNotFound",
            K::DriveInternalError => "DriveInternalError",
            K::InvalidArgument => "InvalidArgument",
            K::SerializationError => "SerializationError",
            K::NotFound => "NotFound",
            K::NotImplemented => "NotImplemented",
            K::DecryptionFailed => "DecryptionFailed",
            K::EncryptionKeyNotFound => "EncryptionKeyNotFound",
            K::ProtocolVersionNotActive => "ProtocolVersionNotActive",
            K::DataContractNotWhole => "DataContractNotWhole",
            K::StaleDataContract => "StaleDataContract",
        }
        .to_string()
    }

    /// Human-readable message
    #[wasm_bindgen(getter)]
    pub fn message(&self) -> String {
        self.message.clone()
    }

    /// The consensus error code when the error is a consensus error (compare it with
    /// `DocumentPropertyConstraintErrorCode` and the other code enums); -1 otherwise.
    #[wasm_bindgen(getter)]
    pub fn code(&self) -> i32 {
        self.code
    }

    /// What a permissions refusal says (code 40156,
    /// `DocumentPermissionErrorCode.DocumentActionNotPermitted`): the action, the document, the
    /// identity that signed and the reason. `undefined` for any other error, for a refusal the
    /// node reported by its code alone, and while the result is unconfirmed: the transition may
    /// still have executed, whatever a node reported.
    #[wasm_bindgen(getter = "documentActionNotPermitted")]
    pub fn document_action_not_permitted(&self) -> Option<DocumentActionNotPermittedWasm> {
        self.document_action_not_permitted.as_deref().cloned()
    }

    /// Whether the error is retryable
    #[wasm_bindgen(getter = "isRetriable")]
    pub fn is_retriable(&self) -> bool {
        self.is_retriable
    }

    /// The verified receipt of the refusal this error reports, `undefined` when the SDK verified
    /// none: a quorum-signed block at `blockHeight` holds the exact transition the SDK sent,
    /// refused with the nonzero `code`, and `gasUsed` is the fee in credits that block's result
    /// records for it, what Platform charged for the refusal.
    ///
    /// It settles nothing on its own. When `isResultUnconfirmed` is `true` the outcome is still
    /// unconfirmed, receipt or not: the kind's own flow accounts for the refusal (an asset-lock
    /// or address-funded write, a transfer or withdrawal of an identity's credits), so reconcile
    /// the original operation before sending another. When it is `false`, the refusal is
    /// Platform's settled verdict and `code` names it. A batch intent's refusal carries its
    /// receipt in `batchError.refusal.receipt` instead.
    #[wasm_bindgen(getter = "refusalReceipt")]
    pub fn refusal_receipt(&self) -> Option<VerifiedTransactionReceiptWasm> {
        self.refusal_receipt
    }

    /// The verified state of the refused transition's keys around the block that refused it,
    /// `undefined` when the SDK verified none: `before` is what those keys held at the block
    /// before `refusalReceipt.blockHeight`, and `after` what they held at that block, each in the
    /// shape of a wait's `stateBeforeBlock.verified` with its own block's `metadata`. It comes
    /// only with `refusalReceipt`.
    ///
    /// The pair shows what the block changed in those keys, the other transitions of that block
    /// included; the cost of the refusal alone is `refusalReceipt.gasUsed`. It settles nothing,
    /// as the receipt does not: read `isResultUnconfirmed` first. `undefined` when the node sent
    /// no pair, which is an ordinary answer.
    #[wasm_bindgen(getter = "refusalStateAroundBlock")]
    pub fn refusal_state_around_block(
        &self,
    ) -> Result<Option<RefusalStateAroundBlockWasm>, WasmSdkError> {
        self.refusal_state_around_block
            .as_deref()
            .cloned()
            .map(RefusalStateAroundBlockWasm::try_from)
            .transpose()
    }

    /// Whether the SDK left the outcome of a submission unconfirmed: a node accepted the
    /// transition or may have received it, and nothing proved what became of it. Reconcile the
    /// original operation before sending a replacement. A `refusalReceipt` does not change it.
    #[wasm_bindgen(getter = "isResultUnconfirmed")]
    pub fn is_result_unconfirmed(&self) -> bool {
        self.result_unconfirmed
    }

    /// The Rust SDK classified the send as definitely refused because it carried a witness.
    /// Use an identity intent to let Rust handle a legacy retry. Supply a zero witness
    /// limit to `signIdentityTransition` only when the network limit was verified as zero.
    #[wasm_bindgen(getter = isWitnessesForbidden)]
    pub fn is_witnesses_forbidden(&self) -> bool {
        self.witnesses_forbidden
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::tonic::metadata::{MetadataMap, MetadataValue};
    use dapi_grpc::tonic::{Code, Status};
    use dash_sdk::dpp::consensus::basic::document::{
        DocumentPropertyConstraintViolatedError, PropertyConstraintViolation,
    };
    use dash_sdk::dpp::consensus::state::contract_moderation::ContractUserBannedError;
    use dash_sdk::dpp::consensus::state::document::document_action_not_permitted_error::{
        DocumentActionNotPermittedError, DocumentActionRefusal,
    };
    use dash_sdk::dpp::consensus::ConsensusError;
    use dash_sdk::dpp::data_contract::errors::DataContractError;
    use dash_sdk::dpp::identity::PartialIdentity;
    use dash_sdk::dpp::platform_value::Identifier;
    use dash_sdk::dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dash_sdk::dpp::state_transition::proof_result::StateTransitionProofResult;
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::platform::proto::ResponseMetadata;
    use dash_sdk::platform::transition::broadcast::StateBeforeBlock;
    use dash_sdk::platform::ContextProvider;
    use rs_dapi_client::transport::TransportError;
    use rs_dapi_client::DapiClientError;
    use wasm_dpp2::consensus_error::DocumentActionRefusalWasm;

    #[test]
    fn should_preserve_only_definite_witness_refusals() {
        let refusal = || {
            let mut status = Status::new(Code::FailedPrecondition, "Witnesses forbidden");
            status
                .metadata_mut()
                .insert("code", MetadataValue::from_static("-32008"));
            SdkError::from(DapiClientError::Transport(TransportError::Grpc(status)))
        };
        assert!(WasmSdkError::from(refusal()).is_witnesses_forbidden());
        let unconfirmed = SdkError::StateTransitionResultUnconfirmed(Box::new(refusal()));
        assert!(!WasmSdkError::broadcast_and_wait(unconfirmed).is_witnesses_forbidden());
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_keep_unconfirmed_submission_non_retriable_with_its_diagnostic() {
        for depth in 0..=2 {
            let mut source = SdkError::StateTransitionResultUnconfirmed(Box::new(
                SdkError::InvalidProvedResponse("document result proof was invalid".into()),
            ));
            for _ in 0..depth {
                source = SdkError::NoAvailableAddressesToRetry(Box::new(source));
            }
            let error = WasmSdkError::from(source);
            assert!(!error.is_retriable());
            assert!(error.message().contains("unconfirmed"));
            assert!(error
                .message()
                .contains("a node accepted it or may have received it"));
            assert!(error
                .message()
                .contains("last error: Invalid Proved Response error"));
            assert!(error
                .message()
                .contains("document result proof was invalid"));
            assert_eq!(error.code(), -1);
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

    /// What the SDK makes of DAPI refusing a transition at CheckTx: a gRPC status carrying the
    /// serialized consensus error in its metadata.
    fn refused_by_platform(consensus_error: &ConsensusError) -> SdkError {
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
        SdkError::from(DapiClientError::Transport(TransportError::Grpc(status)))
    }

    /// The quorum service that vouches for quorum keys gave no answer. No node
    /// is banned for that, but the app should try again: it is transient.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_an_unavailable_quorum_source_as_retriable() {
        let source = SdkError::ContextProviderError(
            dash_sdk::error::ContextProviderError::QuorumSourceUnavailable(
                "current quorums: HTTP 503".to_string(),
            ),
        );
        assert!(!source.can_retry(), "source failures must not ban nodes");
        let message = format!("Failed to fetch identity: {source}");
        let error = WasmSdkError::with_context("Failed to fetch identity", source);

        assert_eq!(error.kind(), WasmSdkErrorKind::ContextProviderError);
        assert!(error.is_retriable());
        assert_eq!(error.message(), message);
    }

    /// Retry exhaustion must preserve application retryability without
    /// attributing the trusted source's failure to a responding node.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_retry_wrapped_unavailable_quorum_source_as_retriable() {
        for depth in 1..=2 {
            let mut source = SdkError::ContextProviderError(
                dash_sdk::error::ContextProviderError::QuorumSourceUnavailable(
                    "current quorums: HTTP 503".to_string(),
                ),
            );
            for _ in 0..depth {
                source = SdkError::NoAvailableAddressesToRetry(Box::new(source));
            }
            assert!(!source.can_retry(), "source failures must not ban nodes");
            let message = format!("Failed to fetch identity: {source}");
            let error = WasmSdkError::with_context("Failed to fetch identity", source);

            assert_eq!(error.kind(), WasmSdkErrorKind::DapiClientError);
            assert!(error.is_retriable(), "retry envelope depth {depth}");
            assert_eq!(error.message(), message);
        }
    }

    /// Only typed quorum-source failures override retry exhaustion.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_keep_unrelated_retry_exhaustion_non_retriable() {
        let source =
            SdkError::NoAvailableAddressesToRetry(Box::new(SdkError::NoAvailableAddressesToRetry(
                Box::new(SdkError::Generic("quorum source unavailable".to_string())),
            )));
        let message = format!("Failed to fetch identity: {source}");
        let error = WasmSdkError::with_context("Failed to fetch identity", source);

        assert_eq!(error.kind(), WasmSdkErrorKind::DapiClientError);
        assert!(!error.is_retriable());
        assert_eq!(error.message(), message);
    }

    /// An SDK without a context provider cannot verify any proof, and retrying cannot change
    /// that: JS reads a context provider error that says what is missing, not a proof failure,
    /// and is not told to retry.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_a_missing_context_provider_as_a_non_retriable_context_provider_error() {
        let error = WasmSdkError::from(SdkError::from(
            dash_sdk::ProofVerifierError::ContextProviderNotSet,
        ));

        assert_eq!(error.kind(), WasmSdkErrorKind::ContextProviderError);
        assert!(!error.is_retriable());
        assert!(
            error.message().contains("context provider is not set"),
            "{}",
            error.message()
        );
    }

    /// What the SDK's retry loop ends a document request with when its node answered at an
    /// older protocol version than the SDK's and then no node was left to ask.
    #[cfg(not(target_arch = "wasm32"))]
    async fn every_node_answered_at_an_older_protocol_version() -> SdkError {
        every_node_answered_with(|| {
            SdkError::StaleNode(dash_sdk::error::StaleNodeError::ProtocolVersion {
                expected_protocol_version: 14,
                received_protocol_version: 13,
            })
        })
        .await
    }

    /// What the SDK's retry loop ends a request with when its node answered with `spared`,
    /// an answer that does not get the node banned, and then no node was left to ask.
    #[cfg(not(target_arch = "wasm32"))]
    async fn every_node_answered_with(spared: fn() -> SdkError) -> SdkError {
        use rs_dapi_client::{Address, AddressList, ExecutionError, ExecutionResponse};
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
                        inner: SdkError::DapiClientError(DapiClientError::NoAvailableAddresses),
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
    /// match its network's. JavaScript gets the configuration error, not a DAPI client error.
    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn should_report_a_request_every_node_answered_at_an_older_protocol_version_as_config() {
        let error = WasmSdkError::from(every_node_answered_at_an_older_protocol_version().await);

        assert_eq!(
            error.kind(),
            WasmSdkErrorKind::Config,
            "{}",
            error.message()
        );
        assert!(!error.is_retriable());
    }

    /// A JavaScript app sets the SDK's protocol version with the `version` option
    /// (`withVersion` on the builder), and has no Rust builder to call: the error names that
    /// option, and says to omit it or to set it to the network's version.
    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn should_name_the_javascript_version_option_when_the_sdk_is_ahead_of_its_network() {
        let message =
            WasmSdkError::from(every_node_answered_at_an_older_protocol_version().await).message();

        for named in [
            "protocol version 13",
            "protocol version 14",
            "`version` option",
            "withVersion",
            "omit it",
            "network's protocol version",
        ] {
            assert!(message.contains(named), "{named}: {message}");
        }
        assert!(!message.contains("with_initial_version"), "{message}");
    }

    /// The JavaScript advice survives the context of the operation that failed, which
    /// prefixes the message.
    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn should_name_the_javascript_version_option_under_the_operation_that_failed() {
        let error = WasmSdkError::with_context(
            "Failed to broadcast",
            every_node_answered_at_an_older_protocol_version().await,
        );
        let message = error.message();

        assert_eq!(error.kind(), WasmSdkErrorKind::Config);
        assert!(message.starts_with("Failed to broadcast: "), "{message}");
        assert!(message.contains("`version` option"), "{message}");
        assert!(!message.contains("with_initial_version"), "{message}");
    }

    /// No node can help an SDK older than its network: the app has to update it. JavaScript
    /// gets the configuration error, which is not retriable.
    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn should_report_a_request_no_node_could_answer_readably_on_a_newer_network_as_config() {
        let error = WasmSdkError::from(
            every_node_answered_with(|| {
                SdkError::StaleNode(dash_sdk::error::StaleNodeError::NewerProtocolVersion {
                    supported_protocol_version: 15,
                    network_protocol_version: 16,
                    error: Box::new(drive_proof_verifier::Error::ProtocolError {
                        error: "unexpected variant".to_string(),
                    }),
                })
            })
            .await,
        );

        assert_eq!(
            error.kind(),
            WasmSdkErrorKind::Config,
            "{}",
            error.message()
        );
        assert!(error.message().contains("update the SDK"));
        assert!(!error.is_retriable());
    }

    #[test]
    fn should_carry_the_code_of_a_consensus_error_platform_refused_the_transition_with() {
        let error = WasmSdkError::from(refused_by_platform(&property_constraint_violated()));

        assert_eq!(error.kind(), WasmSdkErrorKind::Protocol);
        assert_eq!(error.code(), 10422);
    }

    /// A permissions refusal keeps its fields wherever it keeps its code: refused as it is
    /// broadcast, by the SDK before that, or while the SDK waits for the result.
    #[test]
    fn should_carry_what_a_permissions_refusal_says() {
        let actor_id = Identifier::new([2; 32]);
        let refusal = || {
            ConsensusError::from(DocumentActionNotPermittedError::new(
                Identifier::new([1; 32]),
                "page".to_string(),
                "replace".to_string(),
                actor_id,
                DocumentActionRefusal::FieldsNotGranted,
            ))
        };
        let reported = |cause| {
            SdkError::from(StateTransitionBroadcastError {
                code: 40156,
                message: "not permitted".to_string(),
                cause,
                receipt: None,
                state_around_block: None,
            })
        };

        for error in [
            WasmSdkError::from(refused_by_platform(&refusal())),
            WasmSdkError::with_context("Failed to replace", refused_by_platform(&refusal())),
            WasmSdkError::from(ProtocolError::from(refusal())),
            WasmSdkError::from(reported(Some(refusal()))),
        ] {
            assert_eq!(error.code(), 40156);
            let refused = error
                .document_action_not_permitted()
                .expect("the refusal's fields");
            assert_eq!(
                refused.reason(),
                DocumentActionRefusalWasm::FieldsNotGranted
            );
            assert_eq!(refused.action(), "replace");
            assert_eq!(Identifier::from(refused.actor_id()), actor_id);
        }

        let settled = WasmSdkError::broadcast_and_wait(reported(Some(refusal())));
        assert!(settled.document_action_not_permitted().is_some());

        // The node gave the code without the error, another refusal, and a refusal of a
        // transition an earlier node may have taken
        let unconfirmed =
            || SdkError::StateTransitionResultUnconfirmed(Box::new(reported(Some(refusal()))));
        for error in [
            WasmSdkError::from(reported(None)),
            WasmSdkError::from(refused_by_platform(&contract_user_banned())),
            WasmSdkError::from(unconfirmed()),
            WasmSdkError::broadcast_and_wait(unconfirmed()),
        ] {
            assert_eq!(error.document_action_not_permitted(), None);
        }
    }

    #[test]
    fn should_carry_the_consensus_code_under_the_message_of_the_operation_that_failed() {
        let error = WasmSdkError::with_context(
            "Failed to mint tokens",
            refused_by_platform(&contract_user_banned()),
        );

        assert_eq!(error.kind(), WasmSdkErrorKind::Protocol);
        assert_eq!(error.code(), 41107);
        assert!(!error.is_retriable());
        assert_eq!(
            error.message(),
            format!(
                "Failed to mint tokens: Protocol error: {}",
                contract_user_banned()
            )
        );
    }

    #[test]
    fn should_carry_the_code_of_a_consensus_error_the_sdk_caught_before_broadcast() {
        let error = WasmSdkError::from(ProtocolError::from(property_constraint_violated()));

        assert_eq!(error.kind(), WasmSdkErrorKind::Protocol);
        assert_eq!(error.code(), 10422);
    }

    #[test]
    fn should_carry_the_code_of_a_consensus_error_through_a_wasm_dpp_error() {
        let dpp_error = WasmDppError::from(ProtocolError::from(contract_user_banned()));
        let error = WasmSdkError::from(dpp_error);

        assert_eq!(error.kind(), WasmSdkErrorKind::Protocol);
        assert_eq!(error.code(), 41107);
    }

    #[test]
    fn should_carry_the_code_platform_refuses_a_contract_error_with() {
        let contract_error = DataContractError::InvalidContractStructure("malformed".to_string());
        let error = WasmSdkError::from(WasmDppError::from(ProtocolError::from(contract_error)));

        assert_eq!(error.code(), 10231);
    }

    #[test]
    fn should_report_no_code_for_a_protocol_error_that_is_not_a_consensus_error() {
        let error = WasmSdkError::from(ProtocolError::Generic("not consensus".to_string()));

        assert_eq!(error.code(), -1);
    }

    /// A contract not whole at a protocol version keeps its own kind through every path it
    /// reaches JS by (on its own, from the DPP binding, or carried by an SDK error, as a
    /// publish gives it), so an app tells it from other protocol errors without reading the
    /// message.
    #[test]
    fn should_keep_the_kind_of_a_data_contract_not_whole_error() {
        use dash_sdk::dpp::data_contract::errors::{
            DataContractNotWholeError, DataContractPartNotWhole,
        };
        let not_whole = || {
            ProtocolError::from(DataContractNotWholeError::new(
                8,
                DataContractPartNotWhole::Tokens,
            ))
        };

        for error in [
            WasmSdkError::from(not_whole()),
            WasmSdkError::from(WasmDppError::from(not_whole())),
            WasmSdkError::from(SdkError::Protocol(not_whole())),
        ] {
            assert_eq!(error.kind(), WasmSdkErrorKind::DataContractNotWhole);
            assert_eq!(error.name(), "DataContractNotWhole");
            assert!(error.message().contains("tokens"));
            assert_eq!(error.code(), -1);
        }
    }

    /// A query the network cannot serve yet is refused before it is sent: JS can tell it
    /// from other failures by its kind, and retrying it sooner does not help, unless the
    /// query for the network's version failed: then the network may serve it already.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_a_query_the_network_cannot_serve_yet_by_its_kind() {
        for pinned in [false, true] {
            let refused = SdkError::ProtocolVersionNotActive {
                method: "get_contract_fee_pots",
                required: 14,
                feature: None,
                network: 13,
                pinned,
                cause: None,
            };
            let message = refused.to_string();
            let error = WasmSdkError::from(refused);
            assert_eq!(error.kind(), WasmSdkErrorKind::ProtocolVersionNotActive);
            assert_eq!(error.name(), "ProtocolVersionNotActive");
            assert!(!error.is_retriable(), "pinned {pinned}");
            assert_eq!(error.message(), message);
        }

        let unconfirmed = WasmSdkError::from(SdkError::ProtocolVersionNotActive {
            method: "get_contract_fee_pots",
            required: 14,
            feature: None,
            network: 0,
            pinned: false,
            cause: Some(Box::new(SdkError::Generic("all nodes refused".to_string()))),
        });
        assert_eq!(
            unconfirmed.kind(),
            WasmSdkErrorKind::ProtocolVersionNotActive
        );
        assert!(unconfirmed.is_retriable());
        assert!(
            unconfirmed.message().contains("all nodes refused"),
            "the reason the version is unknown reaches JS: {}",
            unconfirmed.message()
        );

        let refused_for_quorum_key = |error| {
            WasmSdkError::from(SdkError::ProtocolVersionNotActive {
                method: "get_contract_fee_pots",
                required: 14,
                feature: None,
                network: 0,
                pinned: false,
                cause: Some(Box::new(SdkError::Proof(
                    dash_sdk::ProofVerifierError::QuorumKeyUnavailable {
                        quorum_type: 106,
                        quorum_hash: [2; 32],
                        core_chain_locked_height: 1,
                        error,
                    },
                ))),
            })
        };

        // A non-trusted wasm SDK can never verify the network's version: its context
        // provider gives no quorum keys. Retrying does not help.
        let non_trusted = crate::context_provider::WasmContext {}
            .get_quorum_public_key(106, [2; 32], 1)
            .expect_err("a non-trusted context gives no quorum keys");
        let unverifiable = refused_for_quorum_key(non_trusted);
        assert_eq!(
            unverifiable.kind(),
            WasmSdkErrorKind::ProtocolVersionNotActive
        );
        assert!(!unverifiable.is_retriable());
        assert!(unverifiable.message().contains("Non-trusted mode"));

        // A trusted context whose quorum service did not answer may get the key later.
        let unreachable = refused_for_quorum_key(dash_sdk::error::ContextProviderError::Generic(
            "Failed to find quorum: HTTP 503".to_string(),
        ));
        assert!(unreachable.is_retriable());
    }

    /// A query no node answers as the requested result type is the app's argument to change:
    /// JS reads it as an invalid argument, and retrying it does not help.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_a_query_no_node_can_answer_as_its_result_type_as_an_invalid_argument() {
        let reason = "a documents select cannot be grouped".to_string();
        let error = WasmSdkError::from(SdkError::InvalidRequest(reason.clone()));
        assert_eq!(error.kind(), WasmSdkErrorKind::InvalidArgument);
        assert_eq!(error.name(), "InvalidArgument");
        assert!(!error.is_retriable());
        assert_eq!(error.message(), reason);
    }

    /// A contract that is out of date is the app's to fetch again: JS can tell it from a bad
    /// proof by its kind, and repeating the request alone does not help.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_an_outdated_contract_with_its_own_kind() {
        let contract_id = dash_sdk::platform::Identifier::new([5; 32]);
        let error = WasmSdkError::from(SdkError::StaleDataContract { contract_id });
        assert_eq!(error.kind(), WasmSdkErrorKind::StaleDataContract);
        assert_eq!(error.name(), "StaleDataContract");
        assert!(!error.is_retriable());
        assert!(
            error.message().contains(&format!("{contract_id}")),
            "{}",
            error.message()
        );
    }

    /// A contract the SDK does not hold is told from other failures of the context provider by
    /// its kind, and named in the message.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_a_contract_the_sdk_does_not_hold_as_a_missing_dependency() {
        let contract_id = dash_sdk::platform::Identifier::new([5; 32]);
        let error = WasmSdkError::from(SdkError::ContextProviderError(
            dash_sdk::error::ContextProviderError::DataContractsNotHeld {
                contract_ids: vec![contract_id],
            },
        ));
        assert_eq!(error.kind(), WasmSdkErrorKind::MissingDependency);
        assert!(error.message().contains(&format!("{contract_id}")));
        assert!(!error.is_retriable());
    }

    /// A node behind a protocol upgrade the network has proven answered a query that needs
    /// it: another node serves the query, so JS may retry it.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_a_node_behind_a_protocol_upgrade_as_a_retriable_stale_node() {
        let error = WasmSdkError::from(SdkError::StaleNode(
            dash_sdk::error::StaleNodeError::BehindProtocolUpgrade {
                required: 14,
                signed: 13,
            },
        ));
        assert_eq!(error.kind(), WasmSdkErrorKind::StaleNode);
        assert!(error.is_retriable());
    }

    #[test]
    fn should_keep_the_broadcast_error_code() {
        let error = WasmSdkError::with_context(
            "Failed to broadcast",
            SdkError::from(StateTransitionBroadcastError {
                code: 40132,
                message: "fee agreement not set".to_string(),
                cause: None,
                receipt: None,
                state_around_block: None,
            }),
        );

        assert_eq!(
            error.kind(),
            WasmSdkErrorKind::StateTransitionBroadcastError
        );
        assert_eq!(error.code(), 40132);
    }

    /// A refusal Platform charged for in block 42, code 41107, with its receipt.
    fn proved_broadcast_error() -> StateTransitionBroadcastError {
        StateTransitionBroadcastError {
            code: 41107,
            message: "refused".to_string(),
            cause: Some(contract_user_banned()),
            receipt: Some(
                dash_sdk::platform::transition::batch::VerifiedTransactionReceipt {
                    block_height: 42,
                    code: 41107,
                    gas_used: 4_321,
                },
            ),
            state_around_block: None,
        }
    }

    fn proved_refusal() -> SdkError {
        SdkError::from(proved_broadcast_error())
    }

    fn proved_receipt() -> VerifiedTransactionReceiptWasm {
        VerifiedTransactionReceiptWasm {
            block_height: 42,
            code: 41107,
            gas_used: 4_321,
        }
    }

    /// A settled refusal reaches JavaScript with its receipt and as confirmed, however the call
    /// converted it; an unconfirmed one carries the same receipt and says it is unconfirmed,
    /// with no verdict, even where the combined call renders it with its cause's kind and code.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_pass_the_refusal_receipt_on_with_the_sdks_classification() {
        for settled in [
            WasmSdkError::from(proved_refusal()),
            WasmSdkError::from(proved_broadcast_error()),
            WasmSdkError::with_context("Failed to put", proved_refusal()),
            WasmSdkError::broadcast_and_wait(proved_refusal()),
        ] {
            assert_eq!(settled.refusal_receipt(), Some(proved_receipt()));
            assert!(!settled.is_result_unconfirmed());
            assert_eq!(settled.code(), 41107);
        }

        let unconfirmed = || SdkError::StateTransitionResultUnconfirmed(Box::new(proved_refusal()));
        for error in [
            WasmSdkError::from(unconfirmed()),
            WasmSdkError::broadcast_and_wait(unconfirmed()),
            WasmSdkError::from(SdkError::NoAvailableAddressesToRetry(Box::new(
                unconfirmed(),
            ))),
        ] {
            assert_eq!(error.refusal_receipt(), Some(proved_receipt()));
            assert!(error.is_result_unconfirmed(), "{}", error.message());
            assert!(!error.is_retriable());
            assert_eq!(error.document_action_not_permitted(), None);
        }

        for error in [
            WasmSdkError::from(refused_by_platform(&contract_user_banned())),
            WasmSdkError::from(SdkError::Generic("boom".to_string())),
            WasmSdkError::generic("boom"),
        ] {
            assert_eq!(error.refusal_receipt(), None);
            assert!(!error.is_result_unconfirmed());
        }
    }

    /// The banned user's balance at block `height`, as one side of the pair is read.
    fn side_at(height: u64, balance: u64) -> StateBeforeBlock {
        StateBeforeBlock {
            state: StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
                id: Identifier::from([3; 32]),
                loaded_public_keys: Default::default(),
                balance: Some(balance),
                revision: None,
                not_found_public_keys: Default::default(),
            }),
            owner_balance: None,
            metadata: ResponseMetadata {
                height,
                ..Default::default()
            },
            proof: Default::default(),
        }
    }

    /// The state around block 42 of [`proved_refusal`].
    fn pair() -> RefusalStateAroundBlock {
        RefusalStateAroundBlock {
            before: side_at(41, 10_000),
            after: side_at(42, 5_679),
        }
    }

    /// [`proved_broadcast_error`] with the state around its block.
    fn proved_broadcast_error_with_pair() -> StateTransitionBroadcastError {
        StateTransitionBroadcastError {
            state_around_block: Some(Box::new(pair())),
            ..proved_broadcast_error()
        }
    }

    fn proved_refusal_with_pair() -> SdkError {
        SdkError::from(proved_broadcast_error_with_pair())
    }

    /// The state around a refusal's block is kept beside its receipt however the call converted
    /// the error, on a settled refusal and on an unconfirmed one, and is absent for an error
    /// without one. It is converted for JavaScript only when read
    /// (`should_hand_javascript_both_sides_of_the_state_around_a_refusals_block`).
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_keep_the_state_around_a_refusals_block_beside_its_receipt() {
        let unconfirmed =
            || SdkError::StateTransitionResultUnconfirmed(Box::new(proved_refusal_with_pair()));
        for (error, unconfirmed) in [
            (WasmSdkError::from(proved_refusal_with_pair()), false),
            (
                WasmSdkError::from(proved_broadcast_error_with_pair()),
                false,
            ),
            (
                WasmSdkError::with_context("Failed to put", proved_refusal_with_pair()),
                false,
            ),
            (
                WasmSdkError::broadcast_and_wait(proved_refusal_with_pair()),
                false,
            ),
            (WasmSdkError::from(unconfirmed()), true),
            (WasmSdkError::broadcast_and_wait(unconfirmed()), true),
            (
                WasmSdkError::from(SdkError::NoAvailableAddressesToRetry(Box::new(
                    unconfirmed(),
                ))),
                true,
            ),
        ] {
            assert_eq!(error.refusal_state_around_block.as_deref(), Some(&pair()));
            assert_eq!(error.refusal_receipt(), Some(proved_receipt()));
            assert_eq!(
                error.is_result_unconfirmed(),
                unconfirmed,
                "{}",
                error.message()
            );
        }

        for error in [
            WasmSdkError::from(proved_refusal()),
            WasmSdkError::from(SdkError::Generic("boom".to_string())),
            WasmSdkError::generic("boom"),
        ] {
            assert!(error.refusal_state_around_block.is_none());
            assert!(error.refusal_state_around_block().unwrap().is_none());
        }
    }

    /// A wait after a separate send gives the error the call that broadcasts and waits gives for
    /// the same answer: the refusal's own kind and code, whether the outcome is unconfirmed, its
    /// receipt and the state around its block, never retriable. Only the message differs: it
    /// keeps the one `?` gives, as it did not broadcast; any other failure keeps the whole
    /// conversion `?` gives it.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_give_a_wait_after_a_separate_send_the_error_of_a_combined_call() {
        let unconfirmed =
            || SdkError::StateTransitionResultUnconfirmed(Box::new(proved_refusal_with_pair()));
        // A refusal no proof came with
        let bare_unconfirmed = || {
            SdkError::StateTransitionResultUnconfirmed(Box::new(SdkError::from(
                StateTransitionBroadcastError {
                    receipt: None,
                    ..proved_broadcast_error()
                },
            )))
        };
        for (answer, unconfirmed) in [
            (proved_refusal_with_pair as fn() -> SdkError, false),
            (unconfirmed, true),
            (bare_unconfirmed, true),
        ] {
            let combined = WasmSdkError::broadcast_and_wait(answer());
            let standalone = WasmSdkError::wait_after_send(answer());

            assert_eq!(
                standalone.kind(),
                WasmSdkErrorKind::StateTransitionBroadcastError
            );
            assert_eq!(standalone.kind(), combined.kind());
            assert_eq!(standalone.code(), 41107);
            assert_eq!(standalone.code(), combined.code());
            assert_eq!(standalone.is_result_unconfirmed(), unconfirmed);
            assert_eq!(combined.is_result_unconfirmed(), unconfirmed);
            assert!(!standalone.is_retriable() && !combined.is_retriable());
            assert_eq!(standalone.refusal_receipt(), combined.refusal_receipt());
            assert_eq!(
                standalone.refusal_state_around_block.as_deref(),
                combined.refusal_state_around_block.as_deref()
            );
            assert!(combined.message().contains("broadcast accepted"));
            assert_eq!(standalone.message(), WasmSdkError::from(answer()).message());
            assert!(!standalone.message().contains("broadcast accepted"));
            assert_eq!(
                standalone.message().contains("outcome is unconfirmed"),
                unconfirmed,
                "{}",
                standalone.message()
            );
        }

        // A failure that is no refusal keeps the conversion `?` gives it, and is not called a
        // broadcast's
        let timeout =
            || SdkError::TimeoutReached(std::time::Duration::from_secs(1), "no answer".to_string());
        let standalone = WasmSdkError::wait_after_send(timeout());
        let plain = WasmSdkError::from(timeout());
        assert_eq!(standalone.kind(), plain.kind());
        assert_eq!(standalone.message(), plain.message());
        assert_eq!(standalone.is_retriable(), plain.is_retriable());
        assert!(!standalone.is_result_unconfirmed());
        assert!(WasmSdkError::broadcast_and_wait(timeout())
            .message()
            .starts_with("Failed to broadcast: "));
    }

    /// Read from JavaScript, the state around a refusal's block has both sides in the shape of
    /// a wait's `stateBeforeBlock.verified`, each with its own block's metadata.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen_test::wasm_bindgen_test]
    fn should_hand_javascript_both_sides_of_the_state_around_a_refusals_block() {
        use wasm_bindgen::JsValue;
        let get = |value: &JsValue, name: &str| js_sys::Reflect::get(value, &name.into()).unwrap();

        // The exported property, read as JavaScript reads it
        let js = JsValue::from(WasmSdkError::from(proved_refusal_with_pair()));
        let state = get(&js, "refusalStateAroundBlock");
        for (side, height) in [("before", 41u64), ("after", 42)] {
            let side = get(&state, side);
            assert_eq!(
                get(&get(&side, "metadata"), "height"),
                JsValue::from(height)
            );
            assert!(get(&side, "result").is_object());
        }
        assert_eq!(
            get(&get(&js, "refusalReceipt"), "blockHeight"),
            JsValue::from(42u64)
        );

        // A refusal without a pair, and an error that is no refusal, have none
        for error in [
            WasmSdkError::from(proved_refusal()),
            WasmSdkError::generic("boom"),
        ] {
            assert!(get(&JsValue::from(error), "refusalStateAroundBlock").is_undefined());
        }
    }
}
