//! Definitions of errors
use crate::platform::encrypted_for::EncryptedForError;
use crate::platform::transition::batch::VerifiedTransactionReceipt;
use dapi_grpc::platform::v0::StateTransitionBroadcastError as StateTransitionBroadcastErrorProto;
use dapi_grpc::tonic::Code;
use dash_context_provider::is_platform_quorum_type;
pub use dash_context_provider::ContextProviderError;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::EpochIndex;
use dpp::consensus::basic::state_transition::{
    OutputBelowMinimumError, StateTransitionMaxSizeExceededError, TransitionNoInputsError,
    TransitionNoOutputsError,
};
use dpp::consensus::state::address_funds::{AddressDoesNotExistError, AddressNotEnoughFundsError};
use dpp::consensus::ConsensusError;
use dpp::dashcore::hashes::sha256;
use dpp::dashcore::Network;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersionError;
use dpp::{dashcore_rpc, ProtocolError};
use drive_proof_verifier::RefusalStateAroundBlock;
use rs_dapi_client::transport::TransportError;
use rs_dapi_client::{CanRetry, DapiClientError, ExecutionError, TenderdashErrorCode};
use std::fmt::{self, Debug};
use std::time::Duration;

/// The advice that ends the [`Error::Config`] message of a request that ran out of attempts
/// on answers below the SDK's protocol version, before any verified answer showed the network
/// running it. The message reports the answers the request received before its retries
/// ended, not every node: the retries can end with nodes left unasked. It names the Rust
/// builder method; a binding whose callers set the version under another name replaces this
/// suffix with advice that names theirs.
pub const SDK_AHEAD_OF_NETWORK_ADVICE: &str = "if the SDK was set ahead of its network, let it \
     follow the network's protocol version instead, or seed it with the network's version \
     (with_initial_version)";

/// Error type for the SDK
// TODO: Propagate server address and retry information so that the user can retrieve it
#[allow(clippy::large_enum_variant)]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// SDK is not configured properly
    #[error("SDK misconfigured: {0}")]
    Config(String),
    /// The request cannot succeed as written on any node: the SDK refused it before sending
    /// it, because its query syntax or bounds are invalid, no node serves it, or no answer verifies as the requested result
    /// type, or a fresh verified answer showed that the result cannot be returned as that
    /// type (for example several documents for a single-document fetch).
    ///
    /// Every honest node answers it alike, so the SDK neither retries it on another node nor
    /// bans the node that answered. The request has to change. A node's own refusal of a
    /// request (an `INVALID_ARGUMENT` status) stays an [`Error::DapiClientError`].
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// The data contract this client verified a document with is out of date: a verified, fresh
    /// answer holds a document with properties the client's version of the contract does not
    /// know.
    ///
    /// Every honest node proves the same document, so the SDK neither retries the request on
    /// another node nor bans the node that answered. Fetch the contract again
    /// ([`Fetch::fetch`](crate::platform::Fetch::fetch)), then repeat the request with it.
    #[error(
        "data contract {contract_id} is out of date: a document holds properties that the \
         version of the contract this client holds does not know; fetch the contract again and \
         repeat the request"
    )]
    StaleDataContract {
        /// The contract to fetch again.
        contract_id: Identifier,
    },
    /// Drive error
    #[error("Drive error: {0}")]
    Drive(#[from] drive::error::Error),
    /// Drive proof error with associated proof bytes and block info
    #[error("Drive error with associated proof: {0}")]
    DriveProofError(drive::error::proof::ProofError, Vec<u8>, BlockInfo),
    /// DPP error
    #[error("Protocol error: {0}")]
    Protocol(#[from] ProtocolError),
    /// Proof verification error
    #[error("Proof verification error: {0}")]
    Proof(#[source] drive_proof_verifier::Error),
    /// Invalid Proved Response error
    #[error("Invalid Proved Response error: {0}")]
    InvalidProvedResponse(String),
    /// A snapshot alone or an unverified batch refusal leaves execution
    /// unresolved. Check the original transition before resubmitting.
    #[error("state transition execution was not proved: {0}")]
    ExecutionNotProved(String),
    /// A state transition may have been submitted but its outcome is unresolved.
    /// The cause is diagnostic, not permission to create a replacement operation.
    ///
    /// The cause is the last error the submission or its result check ended on. It does
    /// not have to be why the outcome is unknown: after an attempt that may have reached a
    /// node, later attempts can all fail before connecting, and the last of them is the
    /// cause.
    #[error("state transition outcome is unconfirmed: a node accepted it or may have received it; reconcile the original operation before submitting a replacement; last error: {0}")]
    StateTransitionResultUnconfirmed(#[source] Box<Error>),
    /// DAPI client error, for example, connection error
    #[error("Dapi client error: {0}")]
    DapiClientError(rs_dapi_client::DapiClientError),
    /// DAPI mocks error. Present without `mocks` too, so exhaustive matches
    /// don't depend on which crate in the build enabled the feature.
    #[error("Dapi mocks error: {0}")]
    DapiMocksError(#[from] rs_dapi_client::MockError),
    /// Dash core error
    #[error("Dash core error: {0}")]
    CoreError(#[from] dpp::dashcore::Error),
    /// MerkleBlockError
    #[error("Dash core error: {0}")]
    MerkleBlockError(#[from] dpp::dashcore::merkle_tree::MerkleBlockError),
    /// Core client error, for example, connection error
    #[error("Core client error: {0}")]
    CoreClientError(#[from] dashcore_rpc::Error),
    /// Dependency not found, for example data contract for a document not found
    #[error("Required {0} not found: {1}")]
    MissingDependency(String, String),
    /// Total credits in Platform are not found; we must always have credits in Platform
    #[error("Total credits in Platform are not found; it should never happen")]
    TotalCreditsNotFound,
    /// Epoch not found; we must have at least one epoch
    #[error("No epoch found on Platform; it should never happen")]
    EpochNotFound,
    /// SDK operation timeout reached error
    #[error("SDK operation timeout {} secs reached: {}", .0.as_secs(), .1)]
    TimeoutReached(Duration, String),
    /// Platform did not write the random values drawn for this document (`sys.random`): the
    /// document still lacks them in a state later than that of the block that created it.
    /// They are lost for good, so asking again does not help.
    #[error("the random values of document {0} were not written and never will be")]
    RandomValuesNotWritten(Identifier),

    /// Returned when an attempt is made to create an object that already exists in the system
    #[error("Object already exists: {0}")]
    AlreadyExists(String),
    /// Invalid credit transfer configuration
    #[error("Invalid credit transfer: {0}")]
    InvalidCreditTransfer(String),
    /// Identity nonce overflow: the nonce has reached its maximum value and
    /// cannot be incremented further without wrapping to zero.
    #[error("Identity nonce overflow: nonce has reached the maximum value ({0})")]
    NonceOverflow(u64),
    /// Identity nonce not found on Platform.
    ///
    /// Platform returned no nonce for the requested identity (or identity–
    /// contract pair).  This usually means the queried DAPI node has not yet
    /// indexed the identity — for example right after identity creation or
    /// when the node is lagging behind the chain tip.
    ///
    /// **Recovery**: retry the state transition; the SDK will re-fetch the
    /// nonce from a (potentially different) DAPI node on the next attempt.
    #[error("Identity nonce not found on platform: {0}")]
    IdentityNonceNotFound(String),

    /// Drive returned an internal error that is not a consensus error.
    ///
    /// Contains the decoded human-readable message extracted from the
    /// `drive-error-data-bin` gRPC metadata (CBOR map, `message` field).
    /// Typically a storage-level failure (e.g., GroveDB constraint violation).
    #[error("Drive internal error: {0}")]
    DriveInternalError(String),

    /// Drive failed to evaluate the CheckTx of a state transition, on every node that
    /// answered the broadcast, with the text the encoded error info holds.
    ///
    /// Only ever the cause inside [`Error::StateTransitionResultUnconfirmed`]: the answers are
    /// the nodes' word alone, so the transition is not known to be refused, and no node is
    /// known to hold it, so there is no result to wait for. Once an earlier attempt may have
    /// delivered the transition, the cause is [`Error::DriveInternalError`].
    #[error("Drive internal error: {0}")]
    DriveCheckTxFailed(String),

    /// Generic error
    // TODO: Use domain specific errors instead of generic ones
    #[error("SDK error: {0}")]
    Generic(String),

    /// Context provider error
    #[error("Context provider error: {0}")]
    ContextProviderError(#[from] ContextProviderError),

    /// Operation cancelled - cancel token was triggered, timeout, etc.
    #[error("Operation cancelled: {0}")]
    Cancelled(String),

    /// Remote node is stale; try another server
    #[error(transparent)]
    StaleNode(#[from] StaleNodeError),

    /// Error returned when trying to broadcast a state transition
    #[error(transparent)]
    StateTransitionBroadcastError(#[from] StateTransitionBroadcastError),

    /// All available addresses have been exhausted (banned due to errors).
    /// Contains the last meaningful error that caused addresses to be banned.
    #[error("no available addresses to retry, last error: {0}")]
    NoAvailableAddressesToRetry(Box<Error>),

    /// A property declared `encryptedFor` could not be encrypted or decrypted
    #[error(transparent)]
    EncryptedFor(#[from] EncryptedForError),

    /// The request uses a feature that not every node of the network serves yet, so the
    /// SDK refused it without sending it: nodes of an older release would answer
    /// UNIMPLEMENTED or a different question, and get banned for it.
    ///
    /// Retrying another node cannot help. The same request succeeds once a verified answer
    /// shows the network runs `required`, and this SDK's own version is at least
    /// `required`. See [`Query::protocol_requirement`](crate::platform::Query::protocol_requirement).
    #[error(
        "{method} needs Platform protocol version {required}{}; {}",
        describe_feature(*.feature),
        describe_proven_protocol_version(*.network, *.pinned, .cause.is_some())
    )]
    ProtocolVersionNotActive {
        /// gRPC method of the refused request, e.g. `get_contract_fee_pots`.
        method: &'static str,
        /// Protocol version from which every node serves the request.
        required: u32,
        /// The feature of the request that needs `required`, when the method alone does not,
        /// for example "time-range selections" of a `get_documents` request.
        feature: Option<&'static str>,
        /// Protocol version the SDK could rely on: the lower of its own version and the
        /// newest version a verified answer was signed with; 0 before any verified answer.
        network: u32,
        /// Whether the SDK is pinned to a version below `required`
        /// ([`SdkBuilder::with_version`](crate::SdkBuilder::with_version)): then no answer
        /// can lift the refusal, whatever the network runs.
        pinned: bool,
        /// Why the network's version could not be confirmed, when a query for it failed.
        /// The refusal may then be transient.
        #[source]
        cause: Option<Box<Error>>,
    },
}

/// The feature [`Error::ProtocolVersionNotActive`]'s message names, if any.
fn describe_feature(feature: Option<&'static str>) -> String {
    feature
        .map(|feature| format!(" for {feature}"))
        .unwrap_or_default()
}

/// The end of [`Error::ProtocolVersionNotActive`]'s message.
fn describe_proven_protocol_version(
    network: u32,
    pinned: bool,
    confirmation_failed: bool,
) -> String {
    if pinned {
        "this SDK is pinned to an earlier protocol version".to_string()
    } else if confirmation_failed {
        "the network's protocol version could not be confirmed".to_string()
    } else if network == 0 {
        "the network's protocol version is not verified yet".to_string()
    } else {
        format!("the network is proven at protocol version {network}")
    }
}

impl Error {
    pub(crate) fn transport_error(&self) -> Option<&TransportError> {
        let transport = match self {
            Self::DapiClientError(DapiClientError::Transport(error)) => error,
            Self::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(error)) => {
                error.as_ref()
            }
            Self::NoAvailableAddressesToRetry(error)
            | Self::StateTransitionResultUnconfirmed(error) => return error.transport_error(),
            Self::DapiClientError(..)
            | Self::Config(..)
            | Self::InvalidRequest(..)
            | Self::StaleDataContract { .. }
            | Self::Drive(..)
            | Self::DriveProofError(..)
            | Self::Protocol(..)
            | Self::Proof(..)
            | Self::InvalidProvedResponse(..)
            | Self::ExecutionNotProved(..)
            | Self::DapiMocksError(..)
            | Self::CoreError(..)
            | Self::MerkleBlockError(..)
            | Self::CoreClientError(..)
            | Self::MissingDependency(..)
            | Self::TotalCreditsNotFound
            | Self::EpochNotFound
            | Self::TimeoutReached(..)
            | Self::RandomValuesNotWritten(..)
            | Self::AlreadyExists(..)
            | Self::InvalidCreditTransfer(..)
            | Self::NonceOverflow(..)
            | Self::IdentityNonceNotFound(..)
            | Self::DriveInternalError(..)
            | Self::DriveCheckTxFailed(..)
            | Self::Generic(..)
            | Self::ContextProviderError(..)
            | Self::Cancelled(..)
            | Self::StaleNode(..)
            | Self::StateTransitionBroadcastError(..)
            | Self::EncryptedFor(..)
            | Self::ProtocolVersionNotActive { .. } => return None,
        };
        Some(transport)
    }

    fn has_consensus_metadata(&self) -> bool {
        self.transport_error()
            .is_some_and(|TransportError::Grpc(status)| {
                status
                    .metadata()
                    .contains_key("dash-serialized-consensus-error-bin")
            })
    }

    /// Stop relaying on a definite CheckTx refusal, even when the original
    /// status is retained for its batch item index. This does not prove failure.
    pub fn is_definite_consensus_refusal(&self) -> bool {
        !self.is_state_transition_result_unconfirmed()
            && (self.consensus_error().is_some() || self.has_consensus_metadata())
    }

    /// The typed node hint, including a hint inside a retry or uncertainty envelope.
    pub fn tenderdash_code(&self) -> Option<TenderdashErrorCode> {
        if self.has_consensus_metadata() {
            return None;
        }
        self.transport_error()?.tenderdash_code()
    }

    /// Only a definite refusal permits a new signature. A previous dispatch
    /// may have reached a node even if the last one rejected witnesses.
    pub fn is_witnesses_forbidden(&self) -> bool {
        !self.is_state_transition_result_unconfirmed()
            && self.tenderdash_code() == Some(TenderdashErrorCode::WitnessesForbidden)
    }

    /// Whether an unresolved submission must be reconciled before replacement.
    pub fn is_state_transition_result_unconfirmed(&self) -> bool {
        match self {
            Self::StateTransitionResultUnconfirmed(_) => true,
            Self::NoAvailableAddressesToRetry(inner) => {
                inner.is_state_transition_result_unconfirmed()
            }
            _ => false,
        }
    }

    /// A failed CheckTx as the SDK reports it: unconfirmed, with nothing to wait for.
    fn check_tx_failed(message: String) -> Self {
        Self::DriveCheckTxFailed(message).into_unconfirmed()
    }

    /// Whether this unconfirmed transition leaves nothing to wait for: every node that
    /// answered said Drive failed to evaluate its CheckTx.
    pub(crate) fn has_no_result_to_wait_for(&self) -> bool {
        matches!(
            self,
            Self::StateTransitionResultUnconfirmed(cause)
                if matches!(**cause, Self::DriveCheckTxFailed(_))
        )
    }

    /// The same error for a transition an earlier attempt may have delivered, which does
    /// leave a result to wait for.
    pub(crate) fn with_result_to_wait_for(self) -> Self {
        match self {
            Self::StateTransitionResultUnconfirmed(cause) => {
                Self::StateTransitionResultUnconfirmed(Box::new(match *cause {
                    Self::DriveCheckTxFailed(message) => Self::DriveInternalError(message),
                    cause => cause,
                }))
            }
            error => error,
        }
    }

    /// Preserve the diagnostic cause without nesting uncertainty wrappers.
    pub(crate) fn into_unconfirmed(self) -> Self {
        if self.is_state_transition_result_unconfirmed() {
            self
        } else {
            Self::StateTransitionResultUnconfirmed(Box::new(self))
        }
    }

    /// Inspect the typed duplicate cause, including unresolved/retry envelopes.
    pub(crate) fn is_already_exists(&self) -> bool {
        match self {
            Self::AlreadyExists(_) => true,
            Self::StateTransitionResultUnconfirmed(inner)
            | Self::NoAvailableAddressesToRetry(inner) => inner.is_already_exists(),
            _ => false,
        }
    }

    /// Whether the node answered gRPC `NOT_FOUND`: it does not hold what was asked for, as
    /// opposed to a transport or proof failure. Looks through retry-exhaustion wrappers.
    pub(crate) fn is_not_found(&self) -> bool {
        match self {
            Self::DapiClientError(DapiClientError::Transport(TransportError::Grpc(status))) => {
                status.code() == Code::NotFound
            }
            Self::NoAvailableAddressesToRetry(inner) => inner.is_not_found(),
            _ => false,
        }
    }

    /// Whether this is an [`Error::ProtocolVersionNotActive`] refusal that may lift soon: the
    /// SDK could not learn the network's version for a reason that can pass, such as nodes
    /// or a quorum source not answering, so the network may serve the request already.
    ///
    /// False for any other error, for a refusal the network's verified version explains,
    /// and for one caused by this SDK's own setup: no context provider, or one configured so
    /// that it cannot give quorum keys at all ([`ContextProviderError::Config`]). Retrying
    /// cannot change those. A provider's other failures, such as a quorum service not
    /// answering, may pass.
    pub fn is_transient_protocol_version_refusal(&self) -> bool {
        match self {
            Self::ProtocolVersionNotActive {
                cause: Some(cause), ..
            } => !cause.cannot_verify_answers(),
            _ => false,
        }
    }

    /// Whether this SDK's own setup keeps it from verifying any answer, looking through
    /// retry-exhaustion wrappers.
    fn cannot_verify_answers(&self) -> bool {
        match self {
            Self::NoAvailableAddressesToRetry(last_error) => last_error.cannot_verify_answers(),
            Self::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable { error, .. })
            | Self::ContextProviderError(error) => {
                matches!(error, ContextProviderError::Config(_))
            }
            _ => false,
        }
    }

    /// Whether this error is a trusted quorum-source failure, looking through
    /// nested retry-exhaustion wrappers. This is distinct from
    /// [`CanRetry::can_retry`] and does not affect node-ban attribution.
    pub fn is_quorum_source_unavailable(&self) -> bool {
        match self {
            Self::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_)) => true,
            Self::NoAvailableAddressesToRetry(last_error) => {
                last_error.is_quorum_source_unavailable()
            }
            _ => false,
        }
    }

    /// The consensus verdict this error carries, from the shapes that can
    /// carry one: `StateTransitionBroadcastError` (wait-stream),
    /// `Protocol(ConsensusError)` (CheckTx), and the dapi-client's
    /// exhausted-retry envelope, which it recurses into. Re-audit when this
    /// enum gains another consensus-carrying variant.
    pub fn consensus_error(&self) -> Option<&ConsensusError> {
        match self {
            Self::StateTransitionBroadcastError(broadcast_err) => broadcast_err.cause.as_ref(),
            Self::Protocol(ProtocolError::ConsensusError(ce)) => Some(ce.as_ref()),
            Self::NoAvailableAddressesToRetry(inner) => inner.consensus_error(),
            // An unconfirmed submission's later diagnostic verdict does not
            // establish that an earlier node never accepted the operation.
            Self::StateTransitionResultUnconfirmed(_) => None,
            _ => None,
        }
    }

    /// The verified receipt of the refusal this error reports, when it has one
    /// ([`StateTransitionBroadcastError::receipt`]): a quorum-signed block holds the exact
    /// bytes this SDK sent with the refusal's nonzero code as their result, and records the
    /// fee in credits it charged for them (`gas_used`). It looks through the retry and
    /// uncertainty envelopes, and means a different thing in each place:
    ///
    /// - directly in [`Error::StateTransitionBroadcastError`] (also inside
    ///   [`Error::NoAvailableAddressesToRetry`]), the refusal is settled as Platform's verdict:
    ///   the transition can never execute, and the receipt is its proved cost. Only a batch,
    ///   a data contract create or update, an identity update, a key limits update, a contract
    ///   moderation and a contract fee claim settle this way;
    /// - inside [`Error::StateTransitionResultUnconfirmed`], the receipt proves the same facts
    ///   (these bytes refused in that block with that code, and the fee that block's result
    ///   records), but the SDK does not settle the submission on it: the flows of these kinds
    ///   (asset-lock and address-funded writes, payments out of an identity's credits, and the
    ///   others not listed above) account for a refusal their own way, so the original
    ///   operation is still to be reconciled before anything replaces it. A receipt never
    ///   makes such an error settled, and [`Self::is_state_transition_result_unconfirmed`]
    ///   stays true. These kinds get a receipt only from the wait's answer; the SDK reads no
    ///   block for them.
    ///
    /// `None` for every other error, for a refusal the SDK could prove no receipt of, and for
    /// a refusal whose receipt shows another code than the node reported (the error then stays
    /// unconfirmed).
    pub fn refusal_receipt(&self) -> Option<&VerifiedTransactionReceipt> {
        self.reported_refusal()
            .and_then(|refusal| refusal.receipt.as_ref())
    }

    /// The verified state of the refused transition's keys around the block that refused it,
    /// when this error carries it ([`StateTransitionBroadcastError::state_around_block`]): what
    /// those keys held at the block before that block (`before`) and at that block (`after`),
    /// each side verified against the quorum signature of its own block. It comes only beside
    /// [`Self::refusal_receipt`], whose block is the one between the two sides, and is found
    /// where that receipt is found, through the same envelopes.
    ///
    /// The pair shows what the BLOCK changed in those keys: the fee this refusal cost its
    /// signer, and whatever the other transitions of the same block did to the same keys. The
    /// cost of this one transition is the receipt's `gas_used`, not the difference between
    /// the two sides.
    ///
    /// It settles nothing, as the receipt does not: directly in
    /// [`Error::StateTransitionBroadcastError`] the refusal is Platform's verdict, and inside
    /// [`Error::StateTransitionResultUnconfirmed`] the pair proves what those keys held around
    /// the block that refused these exact bytes, but not that the kind's own flow has
    /// accounted for the refusal, so the original operation is still to be reconciled and
    /// [`Self::is_state_transition_result_unconfirmed`] stays true.
    ///
    /// `None` for every error without a receipt, and for a refusal whose wait did not carry the
    /// pair: the caller turned it off ([`PutSettings::prove_state_before_block`] set to
    /// `Some(false)`), the network runs a protocol version before 16, the node did not prove
    /// it or could not build it in time, the receipt came from a block read after the wait
    /// rather than from the wait's answer, or this SDK has no reader for the kind of
    /// transition. None of these is a failure: the refusal stands on its receipt. A pair that
    /// was carried and did not verify fails the whole answer instead, so it never reaches an
    /// error.
    ///
    /// [`PutSettings::prove_state_before_block`]: crate::platform::transition::put_settings::PutSettings::prove_state_before_block
    pub fn refusal_state_around_block(&self) -> Option<&RefusalStateAroundBlock> {
        self.reported_refusal()
            .and_then(|refusal| refusal.state_around_block.as_deref())
    }

    /// The refusal this error reports, looking through the retry and uncertainty envelopes:
    /// what [`Self::refusal_receipt`] and [`Self::refusal_state_around_block`] read.
    fn reported_refusal(&self) -> Option<&StateTransitionBroadcastError> {
        match self {
            Self::StateTransitionBroadcastError(refusal) => Some(refusal),
            Self::StateTransitionResultUnconfirmed(inner)
            | Self::NoAvailableAddressesToRetry(inner) => inner.reported_refusal(),
            Self::Config(..)
            | Self::InvalidRequest(..)
            | Self::StaleDataContract { .. }
            | Self::Drive(..)
            | Self::DriveProofError(..)
            | Self::Protocol(..)
            | Self::Proof(..)
            | Self::InvalidProvedResponse(..)
            | Self::ExecutionNotProved(..)
            | Self::DapiClientError(..)
            | Self::DapiMocksError(..)
            | Self::CoreError(..)
            | Self::MerkleBlockError(..)
            | Self::CoreClientError(..)
            | Self::MissingDependency(..)
            | Self::TotalCreditsNotFound
            | Self::EpochNotFound
            | Self::TimeoutReached(..)
            | Self::AlreadyExists(..)
            | Self::InvalidCreditTransfer(..)
            | Self::NonceOverflow(..)
            | Self::IdentityNonceNotFound(..)
            | Self::DriveInternalError(..)
            | Self::DriveCheckTxFailed(..)
            | Self::Generic(..)
            | Self::ContextProviderError(..)
            | Self::Cancelled(..)
            | Self::StaleNode(..)
            | Self::EncryptedFor(..)
            | Self::RandomValuesNotWritten(..)
            | Self::ProtocolVersionNotActive { .. } => None,
        }
    }

    /// Whether the node that sent the answer leaves the request's rotation without a ban:
    /// the answer cannot be used, but does not show that the node is at fault.
    pub(crate) fn spares_responder(&self) -> bool {
        matches!(
            self,
            Self::StaleNode(
                StaleNodeError::ProtocolVersion { .. }
                    | StaleNodeError::NewerProtocolVersion { .. }
            )
        )
    }

    /// What names the quorum an answer is signed by, when this client could not get that
    /// quorum's key and the quorum is of the type that signs Platform blocks: a digest of the
    /// quorum's type and hash.
    ///
    /// A node that made the quorum up fails this way, and so does every honest node while
    /// the client's quorum source is behind the network: Platform has moved to a quorum the
    /// source does not list yet. One answer cannot tell which, so the node is banned only
    /// while no other node names the same quorum
    /// ([`AddressList::ban_unless_corroborated`](rs_dapi_client::AddressList::ban_unless_corroborated)).
    /// The answer is not accepted either way.
    ///
    /// `None`, so the node is banned as for any proof that does not verify:
    /// * for a quorum of a type that signs Platform blocks on no network
    ///   ([`is_platform_quorum_type`]). Every honest node uses that type, so another type is
    ///   the node's own lie, such as a proof signed by a quorum of a lower threshold, however
    ///   many nodes send it;
    /// * for a Core chain-locked height no Core block can have (above [`MAX_CORE_HEIGHT`]),
    ///   which an honest node cannot report;
    /// * for a source that gave no answer ([`ContextProviderError::QuorumSourceUnavailable`])
    ///   and for a provider that is not set up to give keys ([`ContextProviderError::Config`]),
    ///   which [`From<drive_proof_verifier::Error>`] turns into errors that are not `Proof`
    ///   and never ban a node. A `Proof(QuorumKeyUnavailable)` built directly holds such an
    ///   error only after a fresh answer of the source showed the quorum absent, which is the
    ///   case this weighs.
    ///
    /// The network is not known here, so a Platform type of another network counts too: that
    /// is an SDK set up for the wrong network, where every node answers alike.
    pub(crate) fn quorum_without_key(&self) -> Option<[u8; 32]> {
        match self {
            Self::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
                ..
            }) if *core_chain_locked_height <= MAX_CORE_HEIGHT
                && PLATFORM_NETWORKS
                    .iter()
                    .any(|network| is_platform_quorum_type(*network, *quorum_type)) =>
            {
                let mut named = Vec::with_capacity(4 + quorum_hash.len());
                named.extend_from_slice(&quorum_type.to_le_bytes());
                named.extend_from_slice(quorum_hash);
                Some(sha256::Hash::hash(&named).to_byte_array())
            }
            _ => None,
        }
    }

    /// The error a request reports when every one of its attempts ended with this kind of
    /// error and no attempt is left.
    ///
    /// When every node asked answered a document query at an older protocol version than the
    /// SDK's, while no verified answer has shown the network running the SDK's version, the
    /// request fails as a configuration error: the SDK may be set ahead of its network.
    ///
    /// When no answer could be verified on a network proven to run a protocol version newer
    /// than this build knows, the request fails as a configuration error too: the SDK has to
    /// be updated.
    ///
    /// When every node asked named a quorum this client has no key for, and more than one
    /// node named the same one, the request fails because the client's quorum source is
    /// behind the network ([`ContextProviderError::QuorumSourceUnavailable`]), not because a
    /// proof failed: the same request works once the source lists the quorum.
    pub(crate) fn into_exhausted_error(self) -> Self {
        match self {
            Self::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
                error,
            }) => {
                Self::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(format!(
                "quorum {quorum_type}:{} at Core chain-locked height {core_chain_locked_height}: \
                 more than one node names this quorum and the quorum source does not give its \
                 key yet ({error})",
                hex::encode(quorum_hash)
            )))
            }
            // The message holds none of the verifier's own text, which the bindings that
            // classify an error by its words would read.
            Self::StaleNode(StaleNodeError::NewerProtocolVersion {
                supported_protocol_version: supported,
                network_protocol_version: network,
                ..
            }) => Self::Config(format!(
                "the network runs protocol version {network}, and this SDK knows protocol \
                 versions up to {supported}: it cannot read every answer of the newer version, \
                 and could read no answer to this request; update the SDK to a release that \
                 knows protocol version {network}"
            )),
            Self::StaleNode(StaleNodeError::ProtocolVersion {
                received_protocol_version: signed,
                expected_protocol_version: sdk,
            }) => Self::Config(format!(
                "the last answer names protocol version {signed}, below the SDK's protocol \
                 version {sdk}, and no verified answer has yet shown the network running \
                 {sdk}; {SDK_AHEAD_OF_NETWORK_ADVICE}"
            )),
            error => error,
        }
    }
}

/// Every network, for the quorum types that sign Platform blocks on any of them.
const PLATFORM_NETWORKS: [Network; 4] = [
    Network::Mainnet,
    Network::Testnet,
    Network::Devnet,
    Network::Regtest,
];

/// The highest height a Core block can have: Dash Core keeps block heights as signed 32-bit
/// integers.
const MAX_CORE_HEIGHT: u32 = i32::MAX as u32;

/// A trusted source outage is not the responding node's fault. Preserve that
/// attribution and quorum context. A missing context provider, or one configured so that
/// it cannot serve a lookup the verifier makes (a quorum key, or a data contract or token
/// configuration a proof is read with), is this SDK's own setup, which no node can change:
/// it is a configuration error that is not retried and bans no node. A data contract the
/// client's context cannot give as the request needs it fails every node's answer alike,
/// and is not retried either. A verified result no node can return as the requested type
/// is the request's to change ([`Error::InvalidRequest`]). A verified document with
/// properties the client's contract does not know means the contract has to be fetched again
/// ([`Error::StaleDataContract`]). A block seed at a protocol version newer than this build
/// knows needs a newer SDK, not another node ([`Error::Config`]). Every other verifier
/// failure stays `Proof`.
impl From<drive_proof_verifier::Error> for Error {
    fn from(value: drive_proof_verifier::Error) -> Self {
        match value {
            drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
                error: ContextProviderError::QuorumSourceUnavailable(reason),
            } => Self::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(format!(
                "quorum {quorum_type}:{} at Core chain-locked height {core_chain_locked_height}: {reason}",
                hex::encode(quorum_hash)
            ))),
            drive_proof_verifier::Error::QuorumKeyUnavailable {
                error: error @ ContextProviderError::Config(_),
                ..
            }
            | drive_proof_verifier::Error::ContextProviderError(
                error @ ContextProviderError::Config(_),
            ) => Self::ContextProviderError(error),
            drive_proof_verifier::Error::ContextProviderNotSet => {
                Self::ContextProviderError(ContextProviderError::Config(
                    "context provider is not set, so no proof can be verified; set one with \
                     SdkBuilder::with_context_provider() or Sdk::set_context_provider()"
                        .to_string(),
                ))
            }
            drive_proof_verifier::Error::ContextProviderError(
                error @ ContextProviderError::DataContractFailure(_),
            ) => Self::ContextProviderError(error),
            // Every honest node proves the same result, so it is the request's to change.
            drive_proof_verifier::Error::UnusableVerifiedResult { reason } => {
                Self::InvalidRequest(reason)
            }
            // Raised only for a document a quorum signed, so no node is at fault.
            drive_proof_verifier::Error::StaleDataContract { contract_id } => {
                Self::StaleDataContract { contract_id }
            }
            error @ drive_proof_verifier::Error::BlockSeedNotSupported { .. } => {
                Self::Config(format!("{error}; update the SDK"))
            }
            error => Self::Proof(error),
        }
    }
}

impl From<dash_platform_queries::Error> for Error {
    fn from(value: dash_platform_queries::Error) -> Self {
        match value {
            dash_platform_queries::Error::Config(msg) => Self::Config(msg),
            dash_platform_queries::Error::InvalidRequest(msg) => Self::InvalidRequest(msg),
            dash_platform_queries::Error::Drive(e) => Self::Drive(e),
            dash_platform_queries::Error::Protocol(e) => Self::Protocol(e),
        }
    }
}

/// A refusal from a versioned wait. Only the receipt, and the state around its block that was
/// read beside it, are authenticated. Keep the hints alongside them until the caller selects
/// its error type.
pub(crate) struct WaitRefusal {
    pub error: StateTransitionBroadcastError,
    pub item_index: Option<u32>,
    pub receipt: Option<VerifiedTransactionReceipt>,
    /// The state of the transition's keys around the block of `receipt`, when the answer
    /// carried it and it verified beside that receipt. Never set without `receipt`.
    pub state_around_block: Option<Box<RefusalStateAroundBlock>>,
}

/// As a derived `Debug` would write it, with the state around the block in its short form
/// ([`debug_state_around_block`]).
impl Debug for WaitRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("WaitRefusal");
        out.field("error", &self.error)
            .field("item_index", &self.item_index)
            .field("receipt", &self.receipt);
        debug_state_around_block(&mut out, self.state_around_block.as_deref());
        out.finish()
    }
}

impl WaitRefusal {
    /// The refusal with the receipt the wait's answer carried, and the state around that
    /// receipt's block, when that receipt proves it ([`StateTransitionBroadcastError::proved_by`]):
    /// what every error type a wait's refusal becomes takes them from, the SDK's own
    /// ([`Error`]) and a batch intent's (`BatchError`).
    pub(crate) fn proved(self) -> StateTransitionBroadcastError {
        self.error.proved_by(self.receipt, self.state_around_block)
    }
}

/// The refusal with the receipt the wait's answer carried, and the state around that receipt's
/// block, when that receipt proves it ([`WaitRefusal::proved`]). The item index is a node hint
/// and is not kept.
impl From<WaitRefusal> for Error {
    fn from(refusal: WaitRefusal) -> Self {
        refusal.proved().into()
    }
}

/// State transition broadcast error
#[derive(Clone, thiserror::Error)]
#[error("state transition broadcast error: {message}")]
pub struct StateTransitionBroadcastError {
    /// Error code
    pub code: u32,
    /// Error message
    pub message: String,
    /// Consensus error caused the state transition broadcast error
    pub cause: Option<ConsensusError>,
    /// The verified receipt of this refusal, when the SDK has one: a quorum-signed block at
    /// [`block_height`](VerifiedTransactionReceipt::block_height) holds the exact bytes this
    /// SDK sent, with this refusal's nonzero `code` as their result, and
    /// [`gas_used`](VerifiedTransactionReceipt::gas_used) is the fee in credits that block's
    /// result records for them: what the block charged for the refusal (see
    /// [`VerifiedTransactionReceipt::gas_used`] for what that sum holds).
    ///
    /// In an error the SDK returns, only [`Self::proved_by`] has set it, and only to a receipt
    /// whose code is this refusal's `code`. So `code` is then proved too, while `message` stays
    /// the node's word; `cause` is the node's decoded detail, kept only while its own code is
    /// the proved one when the refusal settles. A value built by hand carries whatever its
    /// author put here.
    ///
    /// A receipt is not a verdict on its own. Whether the refusal is Platform's final answer
    /// depends on where this error sits: directly in [`Error::StateTransitionBroadcastError`] it
    /// is, and inside [`Error::StateTransitionResultUnconfirmed`] it is not, receipt or not
    /// (see [`Error::refusal_receipt`]). `None` when no receipt that proves the refusal was
    /// verified: the wait's answer carried none (a wait below protocol version 16 returns a
    /// refusal without one) and no proved block was read, or the receipt the SDK read shows
    /// another code.
    pub receipt: Option<VerifiedTransactionReceipt>,
    /// The verified state of this transition's keys around the block that refused it, when
    /// the wait's answer carried it beside [`receipt`](Self::receipt): `before` is what those
    /// keys held at the block before the receipt's block, and `after` what they held at the
    /// receipt's block, each side verified against the quorum signature of its own block and
    /// both tied to that block by the receipt. The transition did not execute, so both sides
    /// are read as they stand, each key a value or absent.
    ///
    /// The pair shows what the BLOCK changed in those keys: the fee the refusal cost its
    /// signer, and whatever the other transitions of the same block did to the same keys. The
    /// cost of this one transition is the receipt's
    /// [`gas_used`](VerifiedTransactionReceipt::gas_used), not the difference between the two
    /// sides.
    ///
    /// In an error the SDK returns, only [`Self::proved_by`] has set it, together with the
    /// receipt it was read beside, so it is never present without `receipt`. A value built by
    /// hand carries whatever its author put here. Like the receipt, it is no verdict on its
    /// own: where this error sits says whether the refusal is settled
    /// ([`Error::refusal_state_around_block`]).
    ///
    /// `None` when the wait's answer carried no pair: the caller turned it off
    /// (`PutSettings::prove_state_before_block` set to `Some(false)`), the network runs a
    /// protocol version before 16, the node did not prove it, the receipt came from a block the
    /// SDK read after the wait, or this SDK has no reader for the kind of transition. Each of
    /// these is an ordinary answer. A pair that was carried and did not verify fails the whole
    /// answer instead.
    pub state_around_block: Option<Box<RefusalStateAroundBlock>>,
}

/// As a derived `Debug` would write it, with the state around the block shortened to the heights
/// of its two blocks (and left out when there is none): its two state proofs would make every
/// logged or asserted refusal many kilobytes long.
impl Debug for StateTransitionBroadcastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("StateTransitionBroadcastError");
        out.field("code", &self.code)
            .field("message", &self.message)
            .field("cause", &self.cause)
            .field("receipt", &self.receipt);
        debug_state_around_block(&mut out, self.state_around_block.as_deref());
        out.finish()
    }
}

/// Adds `state`, the state around a refusal's block, to the `Debug` form of an error that holds
/// it, as the heights of its two blocks, and adds nothing when there is none: the one formatter
/// every refusal type that holds the pair uses, so none prints the two states and proofs, and
/// the form of a refusal without a pair stays what a derived `Debug` writes.
pub(crate) fn debug_state_around_block(
    out: &mut fmt::DebugStruct<'_, '_>,
    state: Option<&RefusalStateAroundBlock>,
) {
    if let Some(state) = state {
        out.field("state_around_block", &CompactStateAroundBlock(state));
    }
}

/// The state around a refusal's block in a `Debug` form that names its two blocks and leaves
/// out the states and proofs.
struct CompactStateAroundBlock<'a>(&'a RefusalStateAroundBlock);

impl Debug for CompactStateAroundBlock<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefusalStateAroundBlock")
            .field("before_height", &self.0.before.metadata.height)
            .field("after_height", &self.0.after.metadata.height)
            .finish_non_exhaustive()
    }
}

impl StateTransitionBroadcastError {
    /// This refusal with `receipt` attached when the receipt proves it: Platform refused
    /// these bytes in a block with a nonzero code, and that code is this refusal's `code`.
    /// Any other receipt (none, one of an executed transition with code 0, or one with
    /// another code than the node reported) leaves the refusal as it is.
    ///
    /// This is the one place a refusal and its receipt are put together: the receipt a
    /// wait's answer carried ([`WaitRefusal`]) and the one a proved block holds (read after
    /// a wait that carried none) both reach the refusal through it.
    ///
    /// `state_around_block` is the state of the transition's keys around that receipt's block,
    /// read beside it from the same answer
    /// ([`drive_proof_verifier::verify_state_transition_refusal_around_verified_inclusion`]),
    /// or `None` (a block read after the wait carries none). It is attached with the receipt
    /// and never without it: a receipt that does not prove the refusal leaves both off.
    pub(crate) fn proved_by(
        mut self,
        receipt: Option<VerifiedTransactionReceipt>,
        state_around_block: Option<Box<RefusalStateAroundBlock>>,
    ) -> Self {
        if let Some(receipt) =
            receipt.filter(|receipt| receipt.proved_included_paid() && receipt.code == self.code)
        {
            self.receipt = Some(receipt);
            self.state_around_block = state_around_block;
        }
        self
    }
}

impl TryFrom<StateTransitionBroadcastErrorProto> for StateTransitionBroadcastError {
    type Error = Error;

    fn try_from(value: StateTransitionBroadcastErrorProto) -> Result<Self, Self::Error> {
        let cause = if !value.data.is_empty() {
            let consensus_error = ConsensusError::deserialize_from_bytes_untrusted(&value.data)
                .map_err(|e| {
                    tracing::debug!("Failed to deserialize consensus error: {}", e);

                    Error::Protocol(e)
                })?;

            Some(consensus_error)
        } else {
            None
        };

        Ok(Self {
            code: value.code,
            message: value.message,
            cause,
            receipt: None,
            state_around_block: None,
        })
    }
}

// TODO: Decompose DapiClientError to more specific errors like connection, node error instead of DAPI client error
impl From<DapiClientError> for Error {
    fn from(value: DapiClientError) -> Self {
        // The nodes asked may run out after a failed CheckTx: the request still ends in what
        // they answered
        if let DapiClientError::NoAvailableAddressesToRetry(transport) = &value {
            if let Some(message) = transport.check_tx_internal_error() {
                return Self::check_tx_failed(message);
            }
        }
        if let DapiClientError::Transport(transport @ TransportError::Grpc(status)) = &value {
            // If we have some consensus error metadata, we deserialize it and return as ConsensusError
            if let Some(consensus_error_value) = status
                .metadata()
                .get_bin("dash-serialized-consensus-error-bin")
            {
                return consensus_error_value
                    .to_bytes()
                    .map(|bytes| {
                        ConsensusError::deserialize_from_bytes_untrusted(&bytes)
                            .map(|consensus_error| {
                                Self::Protocol(ProtocolError::ConsensusError(Box::new(
                                    consensus_error,
                                )))
                            })
                            .unwrap_or_else(|e| {
                                tracing::debug!("Failed to deserialize consensus error: {}", e);
                                Self::Protocol(e)
                            })
                    })
                    .unwrap_or_else(|e| {
                        tracing::debug!("Failed to deserialize consensus error: {}", e);
                        // TODO: Introduce a specific error for this case
                        Self::Generic(format!("Invalid consensus error encoding: {e}"))
                    });
            }
            // A failed CheckTx carries Drive's text still encoded
            if let Some(message) = transport.check_tx_internal_error() {
                return Self::check_tx_failed(message);
            }
            // Check drive-error-data-bin for decoded Drive error messages
            if status.code() == Code::Internal {
                if let Some(drive_error_value) = status.metadata().get_bin("drive-error-data-bin") {
                    match drive_error_value.to_bytes() {
                        Ok(bytes) => {
                            if let Some(message) = extract_drive_error_message(&bytes) {
                                return Self::DriveInternalError(message);
                            }
                        }
                        Err(e) => {
                            tracing::debug!(
                                "Failed to decode drive-error-data-bin metadata: {}",
                                e
                            );
                        }
                    }
                }
            }

            // Otherwise we parse the error code and act accordingly
            if status.code() == Code::AlreadyExists {
                return Self::AlreadyExists(status.message().to_string());
            }
        }

        // Preserve the original DAPI client error for structured inspection
        Self::DapiClientError(value)
    }
}

/// Hard cap on the length of attacker-influenceable CBOR payloads accepted
/// before decoding the `drive-error-data-bin` gRPC metadata.
///
/// gRPC metadata is conventionally bounded around 8 KiB; 64 KiB is comfortably
/// above any legitimate payload. The cap bounds memory only — `ciborium`'s
/// own recursion limit (256) bounds nesting depth and returns
/// `RecursionLimitExceeded` rather than recursing into the stack.
const MAX_CBOR_INPUT_SIZE: usize = 65_536;

// `ciborium` caps recursion at depth 256 and returns
// `Error::RecursionLimitExceeded` (a normal `Err`, not a panic) for deeper
// input, so a hostile peer cannot exhaust the stack here.
fn decode_cbor_value(bytes: &[u8]) -> Option<ciborium::Value> {
    ciborium::from_reader::<ciborium::Value, _>(bytes).ok()
}

/// Extract the `message` text from CBOR-encoded `drive-error-data-bin` metadata.
///
/// The metadata is a CBOR map with optional fields `code`, `message`,
/// `consensus_error`. Returns `Some(message)` when a non-empty `message`
/// text is present. Inputs larger than [`MAX_CBOR_INPUT_SIZE`] are rejected
/// unread.
//
// MIRROR: keep in sync with `walk_cbor_for_key` in
// packages/rs-dapi/src/services/platform_service/error_mapping.rs.
fn extract_drive_error_message(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_CBOR_INPUT_SIZE {
        tracing::debug!(
            len = bytes.len(),
            max = MAX_CBOR_INPUT_SIZE,
            "drive-error-data-bin exceeds size cap; refusing to decode"
        );
        return None;
    }
    let value = decode_cbor_value(bytes)?;
    let map = value.as_map()?;
    for (key, val) in map {
        if key.as_text() == Some("message") {
            if let Some(msg) = val.as_text() {
                if !msg.is_empty() {
                    return Some(msg.to_string());
                }
            }
        }
    }
    None
}

impl From<PlatformVersionError> for Error {
    fn from(value: PlatformVersionError) -> Self {
        Self::Protocol(value.into())
    }
}

impl From<ConsensusError> for Error {
    fn from(value: ConsensusError) -> Self {
        Self::Protocol(ProtocolError::ConsensusError(Box::new(value)))
    }
}

impl From<StateTransitionMaxSizeExceededError> for Error {
    fn from(value: StateTransitionMaxSizeExceededError) -> Self {
        Self::Protocol(ProtocolError::ConsensusError(Box::new(value.into())))
    }
}

impl From<TransitionNoInputsError> for Error {
    fn from(value: TransitionNoInputsError) -> Self {
        Self::Protocol(ProtocolError::ConsensusError(Box::new(value.into())))
    }
}

impl From<TransitionNoOutputsError> for Error {
    fn from(value: TransitionNoOutputsError) -> Self {
        Self::Protocol(ProtocolError::ConsensusError(Box::new(value.into())))
    }
}

impl From<OutputBelowMinimumError> for Error {
    fn from(value: OutputBelowMinimumError) -> Self {
        Self::Protocol(ProtocolError::ConsensusError(Box::new(value.into())))
    }
}

impl From<SimpleConsensusValidationResult> for Error {
    fn from(value: SimpleConsensusValidationResult) -> Self {
        value
            .errors
            .into_iter()
            .next()
            .map(Error::from)
            .unwrap_or_else(|| {
                Error::Protocol(ProtocolError::CorruptedCodeExecution(
                    "state transition structure validation failed without an error".to_string(),
                ))
            })
    }
}

impl From<AddressDoesNotExistError> for Error {
    fn from(value: AddressDoesNotExistError) -> Self {
        Self::Protocol(ProtocolError::ConsensusError(Box::new(value.into())))
    }
}

impl From<AddressNotEnoughFundsError> for Error {
    fn from(value: AddressNotEnoughFundsError) -> Self {
        Self::Protocol(ProtocolError::ConsensusError(Box::new(value.into())))
    }
}

// Retain legacy behavior for generic execution errors that are not DapiClientError
impl<T> From<ExecutionError<T>> for Error
where
    ExecutionError<T>: ToString,
{
    fn from(value: ExecutionError<T>) -> Self {
        // Fallback to a generic string representation
        Self::Generic(value.to_string())
    }
}

impl CanRetry for Error {
    fn can_retry(&self) -> bool {
        matches!(
            self,
            Error::StaleNode(..) | Error::TimeoutReached(_, _) | Error::Proof(_)
        )
    }

    fn is_no_available_addresses(&self) -> bool {
        matches!(
            self,
            Error::DapiClientError(DapiClientError::NoAvailableAddresses)
                | Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(_))
        )
    }

    /// The SDK's own timeout passed while it waited for a node, or the transport got no
    /// answer from one. An error that wraps the last error of a request that ran out of
    /// nodes or of retries reads as that error does.
    fn is_unanswered(&self) -> bool {
        match self {
            Error::TimeoutReached(_, _) => true,
            Error::DapiClientError(error) => error.is_unanswered(),
            Error::NoAvailableAddressesToRetry(last_error)
            | Error::StateTransitionResultUnconfirmed(last_error) => last_error.is_unanswered(),
            _ => false,
        }
    }
}

/// Server returned stale metadata
#[derive(Debug, thiserror::Error)]
pub enum StaleNodeError {
    /// Server returned metadata with outdated height
    #[error("received height is outdated: expected {expected_height}, received {received_height}, tolerance {tolerance_blocks}; try another server")]
    Height {
        /// Expected height - last block height seen by the Sdk
        expected_height: u64,
        /// Block height received from the server
        received_height: u64,
        /// Tolerance - how many blocks can be behind the expected height
        tolerance_blocks: u64,
    },
    /// Server returned metadata with time outside of the tolerance
    #[error(
        "received invalid time: expected {expected_timestamp_ms}ms, received {received_timestamp_ms} ms, tolerance {tolerance_ms} ms; try another server"
    )]
    Time {
        /// Expected time in milliseconds - is local time when the message was received
        expected_timestamp_ms: u64,
        /// Time received from the server in the message, in milliseconds
        received_timestamp_ms: u64,
        /// Tolerance in milliseconds
        tolerance_ms: u64,
    },
    /// Server kept reporting a current epoch that its own proofs contradict
    ///
    /// The epoch index in response metadata is not covered by the quorum
    /// signature, so `ExtendedEpochInfo::fetch_current` only uses it to shape a
    /// proved query and then checks it against the proof. This error means the
    /// check kept failing: every proof showed a newer epoch already started.
    #[error("received epoch is outdated: hinted {hinted_epoch}, proven started epoch {proven_epoch}; try another server")]
    Epoch {
        /// Epoch index the server reported as current in unsigned response metadata
        hinted_epoch: EpochIndex,
        /// Newer epoch index that the server's own proof showed as already started
        proven_epoch: EpochIndex,
    },
    /// Server answered a document query at an older protocol version than the SDK's, and no
    /// verified answer has yet shown the network running the SDK's version
    ///
    /// A document query answer is not verified with the rules of another protocol version than
    /// the one that signed it. The SDK may be set ahead of its network, where every node answers
    /// this way, so the node is not banned: the request moves to another node. A request whose
    /// every attempt ends with this error fails with [`Error::Config`] instead, also when no
    /// node is left to ask.
    #[error("received protocol version {received_protocol_version} is below the SDK's protocol version {expected_protocol_version}; try another server")]
    ProtocolVersion {
        /// Protocol version the SDK verifies the query with
        expected_protocol_version: u32,
        /// Protocol version named in the server's response metadata
        received_protocol_version: u32,
    },
    /// Server's answer could not be read, it names a protocol version newer than any this SDK
    /// build knows, and a verified answer has shown the network running such a version
    ///
    /// A protocol upgrade can store and prove state in forms an older build cannot read, as
    /// protocol version 15 does for data contracts, and then every node's answer fails alike.
    /// So the node is not banned: the request moves to another node. A request whose every
    /// attempt ends with this error fails with [`Error::Config`] instead, also when no node is
    /// left to ask: the SDK has to be updated.
    ///
    /// Only a failure to read what the proof holds ends this way. An answer without a proof,
    /// or one whose signature is refused, is its node's fault on any network.
    #[error("could not read an answer of a network at protocol version {network_protocol_version}, newer than this SDK knows ({supported_protocol_version}): {error}; try another server")]
    NewerProtocolVersion {
        /// Newest protocol version this SDK build knows
        supported_protocol_version: u32,
        /// Newest protocol version a verified answer has shown the network running
        network_protocol_version: u32,
        /// Why the answer could not be read
        #[source]
        error: Box<drive_proof_verifier::Error>,
    },
    /// Server answered a request that needs a newer protocol version with a response
    /// signed at an older one: it is behind the network's protocol upgrade.
    ///
    /// Such a request is sent only once a verified answer has shown the network running
    /// `required`, so unlike [`StaleNodeError::ProtocolVersion`] the node is at fault: it is
    /// banned, and the request moves to another node.
    #[error("received an answer signed at protocol version {signed} to a request that needs {required}; try another server")]
    BehindProtocolUpgrade {
        /// Protocol version from which every node serves the request
        required: u32,
        /// Protocol version in the response metadata
        signed: u32,
    },
    /// Server proved a private document type's store of `total_count` entries for a page from
    /// `position`, which an earlier page showed the store already holds: its snapshot is older
    /// than the one the read started from. A later read, or another server, can serve it.
    #[error("received a private document store of {total_count} entries for a page from position {position}, which it already holds; try another server")]
    PrivateDocumentStoreBehind {
        /// The page's first position
        position: u64,
        /// How many entries the server's snapshot of the store holds
        total_count: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dpp::identity::PartialIdentity;
    use dpp::state_transition::proof_result::StateTransitionProofResult;
    use drive_proof_verifier::StateBeforeBlock;

    /// A wait's refusal keeps the receipt that proves it, its nonzero code being the refusal's,
    /// and drops any other. The receipt is read through the retry and uncertainty envelopes,
    /// and does not change how the error is classified.
    #[test]
    fn should_keep_only_a_receipt_that_proves_the_refusal_through_every_envelope() {
        let receipt = |code| VerifiedTransactionReceipt {
            block_height: 7,
            code,
            gas_used: 90,
        };
        let refusal = |receipt| WaitRefusal {
            error: StateTransitionBroadcastError {
                code: 40100,
                message: "refused".into(),
                cause: None,
                receipt: None,
                state_around_block: None,
            },
            item_index: Some(1),
            receipt,
            state_around_block: None,
        };

        let proved = Error::from(refusal(Some(receipt(40100))));
        assert_eq!(proved.refusal_receipt(), Some(&receipt(40100)));
        assert!(!proved.is_state_transition_result_unconfirmed());
        let retried = Error::NoAvailableAddressesToRetry(Box::new(Error::from(refusal(Some(
            receipt(40100),
        )))));
        assert_eq!(retried.refusal_receipt(), Some(&receipt(40100)));
        let unconfirmed = proved.into_unconfirmed();
        assert!(unconfirmed.is_state_transition_result_unconfirmed());
        assert!(unconfirmed.consensus_error().is_none());
        assert_eq!(unconfirmed.refusal_receipt(), Some(&receipt(40100)));

        for other in [None, Some(receipt(0)), Some(receipt(40101))] {
            assert_eq!(
                Error::from(refusal(other)).refusal_receipt(),
                None,
                "{other:?}"
            );
        }
        assert_eq!(Error::Generic("refused".into()).refusal_receipt(), None);
    }

    /// The state of the keys around a refusal's block, as each side of it is read: the
    /// owner's balance at block `height`.
    fn side_at(height: u64, balance: u64) -> StateBeforeBlock {
        StateBeforeBlock {
            state: StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
                id: Identifier::from([1; 32]),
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
            proof: Proof::default(),
        }
    }

    /// The state around block 7, the block of the receipt the test refusals are proved by.
    fn pair() -> RefusalStateAroundBlock {
        RefusalStateAroundBlock {
            before: side_at(6, 1_000),
            after: side_at(7, 910),
        }
    }

    /// Every refusal type that holds the state around the block writes it in its `Debug`, and a
    /// batch refusal in its `Display` too, as the heights of its two blocks: neither the two
    /// states nor the bytes of their proofs. A refusal without a pair writes no such field.
    #[test]
    fn should_write_the_state_around_the_block_in_debug_without_its_states_or_proofs() {
        use crate::platform::transition::batch::{BatchError, BatchRefusal};
        use dpp::consensus::basic::document::BatchDocumentEraseError;
        let with_proof_bytes = || {
            let mut pair = pair();
            pair.before.proof.grovedb_proof = vec![0xab; 48];
            pair.after.proof.grovedb_proof = vec![0xab; 48];
            Some(Box::new(pair))
        };
        let receipt = Some(VerifiedTransactionReceipt {
            block_height: 7,
            code: 40100,
            gas_used: 90,
        });
        let refusal = |state_around_block| StateTransitionBroadcastError {
            code: 40100,
            message: "refused".into(),
            cause: None,
            receipt,
            state_around_block,
        };
        let wait = WaitRefusal {
            error: refusal(None),
            item_index: Some(1),
            receipt,
            state_around_block: with_proof_bytes(),
        };
        let missing_detail = |state_around_block| BatchError::MissingDetail {
            code: 40100,
            message: "node hint".into(),
            item_index: None,
            receipt,
            state_around_block,
        };
        let refused = BatchError::Refused(Box::new(BatchRefusal {
            error: BatchDocumentEraseError::new(1).into(),
            item_index: None,
            receipt,
            state_around_block: with_proof_bytes(),
        }));

        for written in [
            format!("{:?}", refusal(with_proof_bytes())),
            format!("{wait:?}"),
            format!("{:?}", missing_detail(with_proof_bytes())),
            format!("{refused:?}"),
            refused.to_string(),
        ] {
            assert!(
                written.contains("state_around_block: RefusalStateAroundBlock { before_height: 6, after_height: 7, .. }"),
                "{written}"
            );
            assert!(!written.contains("171, 171"), "{written}");
            assert!(!written.contains("grovedb_proof"), "{written}");
            assert!(!written.contains("VerifiedPartialIdentity"), "{written}");
        }
        for written in [
            format!("{:?}", refusal(None)),
            format!("{:?}", missing_detail(None)),
        ] {
            assert!(!written.contains("state_around_block"), "{written}");
        }
    }

    /// The state around a refusal's block goes on the refusal with the receipt it was read
    /// beside, and only with it: a receipt that does not prove the refusal leaves both off.
    /// It is read through the retry and uncertainty envelopes, as the receipt is, and does not
    /// change how the error is classified.
    #[test]
    fn should_attach_the_state_around_the_block_only_with_the_receipt_that_proves_the_refusal() {
        let receipt = |code| VerifiedTransactionReceipt {
            block_height: 7,
            code,
            gas_used: 90,
        };
        let refusal = |receipt, state_around_block| WaitRefusal {
            error: StateTransitionBroadcastError {
                code: 40100,
                message: "refused".into(),
                cause: None,
                receipt: None,
                state_around_block: None,
            },
            item_index: None,
            receipt,
            state_around_block,
        };

        let proved = Error::from(refusal(Some(receipt(40100)), Some(Box::new(pair()))));
        assert_eq!(proved.refusal_state_around_block(), Some(&pair()));
        // Its `Debug` names the two blocks and leaves the states and proofs out
        let written = format!("{proved:?}");
        assert!(
            written.contains("before_height: 6, after_height: 7"),
            "{written}"
        );
        assert!(!written.contains("grovedb_proof"), "{written}");
        assert_eq!(proved.refusal_receipt(), Some(&receipt(40100)));
        assert!(!proved.is_state_transition_result_unconfirmed());
        let retried = Error::NoAvailableAddressesToRetry(Box::new(Error::from(refusal(
            Some(receipt(40100)),
            Some(Box::new(pair())),
        ))));
        assert_eq!(retried.refusal_state_around_block(), Some(&pair()));
        let unconfirmed = proved.into_unconfirmed();
        assert!(unconfirmed.is_state_transition_result_unconfirmed());
        assert!(unconfirmed.consensus_error().is_none());
        assert_eq!(unconfirmed.refusal_state_around_block(), Some(&pair()));

        // A refusal proved by its receipt whose answer carried no pair has none
        let without = Error::from(refusal(Some(receipt(40100)), None));
        assert_eq!(without.refusal_receipt(), Some(&receipt(40100)));
        assert_eq!(without.refusal_state_around_block(), None);

        for other in [None, Some(receipt(0)), Some(receipt(40101))] {
            let error = Error::from(refusal(other, Some(Box::new(pair()))));
            assert_eq!(error.refusal_receipt(), None, "{other:?}");
            assert_eq!(error.refusal_state_around_block(), None, "{other:?}");
        }
        assert_eq!(
            Error::Generic("refused".into()).refusal_state_around_block(),
            None
        );
    }

    /// Only the typed source failure, including nested retry exhaustion,
    /// receives source attribution; sibling variants and messages do not.
    #[test]
    fn should_identify_only_typed_quorum_source_failures_through_retry_exhaustion() {
        let mut source = Error::ContextProviderError(
            ContextProviderError::QuorumSourceUnavailable("offline".to_string()),
        );
        assert!(source.is_quorum_source_unavailable());
        for _ in 0..2 {
            source = Error::NoAvailableAddressesToRetry(Box::new(source));
            assert!(source.is_quorum_source_unavailable());
        }
        for unrelated in [
            Error::ContextProviderError(ContextProviderError::InvalidQuorum(
                "quorum source unavailable".to_string(),
            )),
            Error::Generic("QuorumSourceUnavailable: quorum source unavailable".to_string()),
        ] {
            assert!(!unrelated.is_quorum_source_unavailable());
            let wrapped = Error::NoAvailableAddressesToRetry(Box::new(unrelated));
            assert!(!wrapped.is_quorum_source_unavailable());
        }
    }

    /// The SDK's own timeout and a transport failure without an answer cannot tell a node
    /// that is down from a client that has lost its network. A status a node sent, and a
    /// failure found in an answer, came from a node the network reached.
    #[test]
    fn should_tell_a_request_no_node_answered_from_a_failed_answer() {
        let lost_connection = dapi_grpc::tonic::Status::from_error(Box::new(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "Software caused connection abort",
        )));
        let lost = || {
            Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                lost_connection.clone(),
            )))
        };
        let unanswered = [
            Error::TimeoutReached(Duration::from_secs(1), "wait".to_string()),
            lost(),
            // The wrappers of a request that ran out of nodes or retries read as their cause.
            Error::NoAvailableAddressesToRetry(Box::new(lost())),
            Error::StateTransitionResultUnconfirmed(Box::new(Error::NoAvailableAddressesToRetry(
                Box::new(lost()),
            ))),
            Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(Box::new(
                TransportError::Grpc(lost_connection.clone()),
            ))),
        ];
        for error in unanswered {
            assert!(error.is_unanswered(), "{error}");
        }

        let answered = [
            Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                dapi_grpc::tonic::Status::unavailable("no healthy upstream"),
            ))),
            Error::from(drive_proof_verifier::Error::RequestError {
                error: "does not verify".to_string(),
            }),
            Error::StaleNode(StaleNodeError::Height {
                expected_height: 10,
                received_height: 3,
                tolerance_blocks: 1,
            }),
            Error::NoAvailableAddressesToRetry(Box::new(Error::from(
                drive_proof_verifier::Error::RequestError {
                    error: "does not verify".to_string(),
                },
            ))),
            Error::DapiClientError(DapiClientError::NoAvailableAddresses),
        ];
        for error in answered {
            assert!(!error.is_unanswered(), "{error}");
        }
    }

    /// Another node cannot serve a request the network has not activated yet, and the
    /// refusal names no node to ban. The message says why it was refused. A stale answer to
    /// such a request is retried elsewhere.
    #[test]
    fn should_not_retry_a_request_the_network_cannot_serve_yet() {
        let refused = |network, pinned, cause: Option<Error>| Error::ProtocolVersionNotActive {
            method: "get_contract_fee_pots",
            required: 14,
            feature: None,
            network,
            pinned,
            cause: cause.map(Box::new),
        };
        for (error, reason) in [
            (refused(13, false, None), "proven at protocol version 13"),
            (refused(0, false, None), "not verified"),
            (refused(0, true, None), "pinned"),
            (refused(13, true, None), "pinned"),
            (
                refused(0, false, Some(Error::Generic("offline".to_string()))),
                "could not be confirmed",
            ),
        ] {
            assert!(!error.can_retry(), "{error}");
            let message = error.to_string();
            assert!(
                message.contains("get_contract_fee_pots")
                    && message.contains("version 14")
                    && message.contains(reason),
                "{message}"
            );
        }
        assert!(std::error::Error::source(&refused(
            0,
            false,
            Some(Error::Generic("offline".into()))
        ))
        .is_some());
        let behind = Error::StaleNode(StaleNodeError::BehindProtocolUpgrade {
            required: 14,
            signed: 13,
        });
        assert!(behind.can_retry());
        assert!(
            !behind.spares_responder(),
            "a node behind an upgrade the network has proven is banned"
        );
    }

    /// A context provider configured so that it cannot serve a lookup the verifier makes,
    /// such as the data contract a document history proof is read with, fails alike for
    /// every node's answer: the request is not retried and no node is banned for it.
    #[test]
    fn should_not_retry_a_lookup_the_context_provider_is_configured_not_to_serve() {
        let error = Error::from(drive_proof_verifier::Error::ContextProviderError(
            ContextProviderError::Config("dump dir not set".to_string()),
        ));
        assert!(
            matches!(
                &error,
                Error::ContextProviderError(ContextProviderError::Config(reason))
                    if reason == "dump dir not set"
            ),
            "{error:?}"
        );
        assert!(!error.can_retry());
    }

    /// Only a proof signed by a quorum the client has no key for is weighed against what
    /// other nodes name. A quorum source that gave no answer and a provider that is not set
    /// up for keys never ban a node, and any other proof failure always does.
    #[test]
    fn should_name_the_quorum_only_of_a_proof_whose_quorum_key_is_missing() {
        let missing_key = |error| drive_proof_verifier::Error::QuorumKeyUnavailable {
            quorum_type: 107,
            quorum_hash: [0x5c; 32],
            core_chain_locked_height: 5232,
            error,
        };
        let named = Error::from(missing_key(ContextProviderError::InvalidQuorum(
            "not listed".to_string(),
        )))
        .quorum_without_key()
        .expect("a Platform quorum without a key");
        for miss in [
            ContextProviderError::InvalidQuorum("not listed".to_string()),
            ContextProviderError::Generic("quorum not found".to_string()),
        ] {
            let error = Error::from(missing_key(miss));
            assert_eq!(error.quorum_without_key(), Some(named), "{error}");
            assert!(error.can_retry(), "{error}");
        }

        // The same hash under another Platform type names another quorum.
        let other_type = Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
            quorum_type: 106,
            quorum_hash: [0x5c; 32],
            core_chain_locked_height: 5232,
            error: ContextProviderError::InvalidQuorum("not listed".to_string()),
        });
        assert!(other_type
            .quorum_without_key()
            .is_some_and(|other| other != named));

        // A Core height no block can have is the node's own lie.
        for core_chain_locked_height in [MAX_CORE_HEIGHT + 1, u32::MAX] {
            let impossible = Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type: 107,
                quorum_hash: [0x5c; 32],
                core_chain_locked_height,
                error: ContextProviderError::InvalidQuorum(
                    "quorum type 107 at core height is not a Platform quorum".to_string(),
                ),
            });
            assert_eq!(
                impossible.quorum_without_key(),
                None,
                "{core_chain_locked_height}"
            );
        }
        let highest = Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
            quorum_type: 107,
            quorum_hash: [0x5c; 32],
            core_chain_locked_height: MAX_CORE_HEIGHT,
            error: ContextProviderError::InvalidQuorum("not listed".to_string()),
        });
        assert!(highest.quorum_without_key().is_some());

        // A type that signs Platform blocks on no network is the node's own lie.
        for quorum_type in [1, 2, 3, 5, 100, 255, u32::MAX] {
            let not_platform = Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type,
                quorum_hash: [0x5c; 32],
                core_chain_locked_height: 5232,
                error: ContextProviderError::InvalidQuorum(format!(
                    "quorum type {quorum_type} is not the Platform quorum"
                )),
            });
            assert_eq!(not_platform.quorum_without_key(), None, "{quorum_type}");
            assert!(not_platform.can_retry());
        }

        let never_bans = [
            Error::from(missing_key(ContextProviderError::QuorumSourceUnavailable(
                "HTTP 503".to_string(),
            ))),
            Error::from(missing_key(ContextProviderError::Config(
                "no quorum source".to_string(),
            ))),
        ];
        for error in never_bans {
            assert_eq!(error.quorum_without_key(), None, "{error}");
            assert!(!error.can_retry(), "{error}");
        }

        let forged = Error::from(drive_proof_verifier::Error::InvalidSignature {
            error: "signature does not match".to_string(),
        });
        assert_eq!(forged.quorum_without_key(), None);
        assert!(forged.can_retry());
    }

    /// A request whose every answer named a quorum that more than one node names ends as a
    /// failure of the quorum source, with the quorum in its message.
    #[test]
    fn should_report_a_shared_quorum_without_a_key_as_a_quorum_source_failure() {
        let error = Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
            quorum_type: 107,
            quorum_hash: [0x5c; 32],
            core_chain_locked_height: 5232,
            error: ContextProviderError::InvalidQuorum("Quorum not found in cache".to_string()),
        })
        .into_exhausted_error();

        assert!(error.is_quorum_source_unavailable(), "{error:?}");
        assert!(!error.can_retry());
        let message = error.to_string();
        assert!(
            message.contains(&format!("107:{}", "5c".repeat(32)))
                && message.contains("height 5232")
                && message.contains("more than one node")
                && message.contains("Quorum not found in cache"),
            "{message}"
        );
    }

    /// A result that verified but cannot be returned as the requested type is the same from
    /// every honest node: the request fails without being retried, and the node is not banned.
    #[test]
    fn should_not_retry_a_verified_result_no_node_can_return_as_the_requested_type() {
        let error = Error::from(drive_proof_verifier::Error::UnusableVerifiedResult {
            reason: "a single-document fetch matched 2 documents".to_string(),
        });
        assert!(
            matches!(&error, Error::InvalidRequest(reason) if reason.contains("matched 2")),
            "{error:?}"
        );
        assert!(!error.can_retry());
    }

    /// A request error the verifier raises while it reads an answer can come from parts of
    /// the answer it has not verified yet, such as the block time a time window resolves
    /// against. A node that forges them must keep being retried away from and banned.
    #[test]
    fn should_retry_a_request_error_raised_while_an_answer_is_verified() {
        let error = Error::from(drive_proof_verifier::Error::RequestError {
            error: "the time window does not resolve at the answer's block time".to_string(),
        });
        assert!(matches!(error, Error::Proof(_)), "{error:?}");
        assert!(error.can_retry());
    }

    /// A refusal may lift soon only when the SDK could not learn the network's version for a
    /// reason that can pass; not when its own setup can never verify an answer, nor when the
    /// network's verified version explains it.
    #[test]
    fn should_call_a_refusal_transient_only_when_its_cause_can_pass() {
        let refused = |cause: Option<Error>| Error::ProtocolVersionNotActive {
            method: "get_contract_fee_pots",
            required: 14,
            feature: None,
            network: 0,
            pinned: false,
            cause: cause.map(Box::new),
        };
        let quorum_key = |error| {
            Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type: 106,
                quorum_hash: [2; 32],
                core_chain_locked_height: 1,
                error,
            })
        };
        let transient = [
            Error::DapiClientError(DapiClientError::NoAvailableAddresses),
            Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(
                "HTTP 503".to_string(),
            )),
            quorum_key(ContextProviderError::InvalidQuorum(
                "unknown yet".to_string(),
            )),
            // What the trusted HTTP provider reports when refetching the quorum lists fails.
            quorum_key(ContextProviderError::Generic(
                "Failed to find quorum: HTTP 503".to_string(),
            )),
            Error::StaleNode(StaleNodeError::Time {
                expected_timestamp_ms: 1,
                received_timestamp_ms: 2,
                tolerance_ms: 0,
            }),
        ];
        for cause in transient {
            let message = cause.to_string();
            assert!(
                refused(Some(cause)).is_transient_protocol_version_refusal(),
                "{message}"
            );
        }
        let permanent = [
            Error::from(drive_proof_verifier::Error::ContextProviderNotSet),
            quorum_key(ContextProviderError::Config(
                "Non-trusted mode is not supported".to_string(),
            )),
            Error::NoAvailableAddressesToRetry(Box::new(quorum_key(ContextProviderError::Config(
                "no quorum source".to_string(),
            )))),
        ];
        for cause in permanent {
            let message = cause.to_string();
            assert!(
                !refused(Some(cause)).is_transient_protocol_version_refusal(),
                "{message}"
            );
        }
        assert!(!refused(None).is_transient_protocol_version_refusal());
        assert!(!Error::Generic("offline".to_string()).is_transient_protocol_version_refusal());
    }

    mod from_dapi_client_error {
        use super::*;
        use assert_matches::assert_matches;
        use base64::Engine;
        use dapi_grpc::tonic::metadata::{MetadataMap, MetadataValue};
        use dpp::consensus::basic::identity::IdentityAssetLockProofLockedTransactionMismatchError;
        use dpp::consensus::basic::BasicError;
        use dpp::dashcore::Txid;
        use dpp::serialization::PlatformSerializableWithPlatformVersion;
        use dpp::version::PlatformVersion;

        #[test]
        fn test_already_exists() {
            let error = DapiClientError::Transport(TransportError::Grpc(
                dapi_grpc::tonic::Status::new(Code::AlreadyExists, "Object already exists"),
            ));

            let sdk_error: Error = error.into();
            assert!(matches!(sdk_error, Error::AlreadyExists(_)));
        }

        #[test]
        fn test_consensus_error() {
            let platform_version = PlatformVersion::latest();

            let consensus_error = ConsensusError::BasicError(
                BasicError::IdentityAssetLockProofLockedTransactionMismatchError(
                    IdentityAssetLockProofLockedTransactionMismatchError::new(
                        Txid::from_byte_array([0; 32]),
                        Txid::from_byte_array([1; 32]),
                    ),
                ),
            );

            let consensus_error_bytes = consensus_error
                .serialize_to_bytes_with_platform_version(platform_version)
                .expect("serialize consensus error to bytes");

            let mut metadata = MetadataMap::new();
            metadata.insert_bin(
                "dash-serialized-consensus-error-bin",
                MetadataValue::from_bytes(&consensus_error_bytes),
            );

            let status =
                dapi_grpc::tonic::Status::with_metadata(Code::InvalidArgument, "Test", metadata);

            let error = DapiClientError::Transport(TransportError::Grpc(status));

            let sdk_error = Error::from(error);

            assert_matches!(
                sdk_error,
                Error::Protocol(ProtocolError::ConsensusError(e)) if matches!(*e, ConsensusError::BasicError(
                    BasicError::IdentityAssetLockProofLockedTransactionMismatchError(_)
                ))
            );
        }

        #[test]
        fn test_consensus_error_with_fixture() {
            let consensus_error_bytes = base64::engine::general_purpose::STANDARD.decode("ATUgJOJEYbuHBqyTeApO/ptxQ8IAw8nm9NbGROu1nyE/kqcgDTlFeUG0R4wwVcbZJMFErL+VSn63SUpP49cequ3fsKw=").expect("decode base64");
            let consensus_error = MetadataValue::from_bytes(&consensus_error_bytes);

            let mut metadata = MetadataMap::new();
            metadata.insert_bin("dash-serialized-consensus-error-bin", consensus_error);

            let status =
                dapi_grpc::tonic::Status::with_metadata(Code::InvalidArgument, "Test", metadata);

            let error = DapiClientError::Transport(TransportError::Grpc(status));

            let sdk_error = Error::from(error);

            assert_matches!(
                sdk_error,
                Error::Protocol(ProtocolError::ConsensusError(e)) if matches!(*e, ConsensusError::BasicError(
                    BasicError::IdentityAssetLockProofLockedTransactionMismatchError(_)
                ))
            );
        }

        #[test]
        fn test_drive_error_data_bin_maps_to_drive_internal_error() {
            let cbor_map = ciborium::Value::Map(vec![
                (
                    ciborium::Value::Text("code".to_string()),
                    ciborium::Value::Integer(13.into()),
                ),
                (
                    ciborium::Value::Text("message".to_string()),
                    ciborium::Value::Text(
                        "storage: identity: a unique key with that hash already exists: \
                         the key already exists in the non unique set [1, 2, 3]"
                            .to_string(),
                    ),
                ),
            ]);
            let mut cbor_bytes = Vec::new();
            ciborium::into_writer(&cbor_map, &mut cbor_bytes).expect("CBOR serialization");

            let mut metadata = MetadataMap::new();
            metadata.insert_bin(
                "drive-error-data-bin",
                MetadataValue::from_bytes(&cbor_bytes),
            );

            let status =
                dapi_grpc::tonic::Status::with_metadata(Code::Internal, "internal", metadata);
            let error = DapiClientError::Transport(TransportError::Grpc(status));

            let sdk_error = Error::from(error);

            assert_matches!(sdk_error, Error::DriveInternalError(msg) if msg.contains("unique key"));
        }

        #[test]
        fn test_internal_error_without_drive_metadata_falls_through() {
            let status = dapi_grpc::tonic::Status::new(Code::Internal, "Internal error");
            let error = DapiClientError::Transport(TransportError::Grpc(status));

            let sdk_error = Error::from(error);

            assert_matches!(sdk_error, Error::DapiClientError(_));
        }

        #[test]
        fn test_non_internal_code_with_drive_metadata_not_intercepted() {
            let cbor_map = ciborium::Value::Map(vec![(
                ciborium::Value::Text("message".to_string()),
                ciborium::Value::Text("some drive error".to_string()),
            )]);
            let mut cbor_bytes = Vec::new();
            ciborium::into_writer(&cbor_map, &mut cbor_bytes).expect("CBOR serialization");

            let mut metadata = MetadataMap::new();
            metadata.insert_bin(
                "drive-error-data-bin",
                MetadataValue::from_bytes(&cbor_bytes),
            );

            let status =
                dapi_grpc::tonic::Status::with_metadata(Code::Unavailable, "unavailable", metadata);
            let error = DapiClientError::Transport(TransportError::Grpc(status));

            let sdk_error = Error::from(error);

            assert_matches!(sdk_error, Error::DapiClientError(_));
        }

        #[test]
        fn test_malformed_cbor_in_drive_error_data_bin_falls_through() {
            let garbage_bytes = vec![0xFF, 0xFE, 0x00, 0x01, 0x02];

            let mut metadata = MetadataMap::new();
            metadata.insert_bin(
                "drive-error-data-bin",
                MetadataValue::from_bytes(&garbage_bytes),
            );

            let status =
                dapi_grpc::tonic::Status::with_metadata(Code::Internal, "internal", metadata);
            let error = DapiClientError::Transport(TransportError::Grpc(status));

            let sdk_error = Error::from(error);

            assert_matches!(sdk_error, Error::DapiClientError(_));
        }

        // Pathological CBOR: 60_000 nested single-pair-map openers (`0xA1`).
        // `ciborium` rejects this at its depth-256 recursion limit with a
        // normal `Err`, so the decode returns `None` without exhausting the
        // stack.
        #[test]
        fn test_deeply_nested_cbor_rejected_without_stack_exhaustion() {
            let payload = vec![0xA1u8; 60_000];
            assert!(super::extract_drive_error_message(&payload).is_none());
        }
    }
}

/// Statuses in DAPI's wire shape, for tests of how the SDK reads them.
#[cfg(test)]
pub(crate) mod test_statuses {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use ciborium::{cbor, Value};
    use dapi_grpc::tonic::metadata::MetadataValue;
    use dapi_grpc::tonic::Status;

    fn cbor_bytes(value: Value) -> Vec<u8> {
        let mut bytes = Vec::new();
        ciborium::into_writer(&value, &mut bytes).expect("encode CBOR");
        bytes
    }

    /// Drive's `info`: base64 of the CBOR map holding its error text.
    pub(crate) fn drive_info(text: &str) -> String {
        STANDARD.encode(cbor_bytes(cbor!({"message" => text}).expect("CBOR map")))
    }

    /// An `Internal` status with a `code` header and the matching `drive-error-data-bin`.
    pub(crate) fn internal_status(code: i64, message: &str) -> Status {
        let data = cbor_bytes(cbor!({"code" => code, "message" => message}).expect("CBOR map"));
        let mut status = Status::internal("opaque");
        status
            .metadata_mut()
            .insert("code", code.to_string().parse().expect("header value"));
        status
            .metadata_mut()
            .insert_bin("drive-error-data-bin", MetadataValue::from_bytes(&data));
        status
    }

    /// DAPI's answer when Drive failed to evaluate the CheckTx of the bytes just sent.
    pub(crate) fn failed_check_tx(text: &str) -> Status {
        internal_status(13, &drive_info(text))
    }
}

#[cfg(test)]
mod check_tx_internal_error_tests {
    use super::test_statuses::{drive_info, failed_check_tx, internal_status};
    use super::*;

    const TEXT: &str = "storage: identity: critical balance overflow error";

    fn converted(status: dapi_grpc::tonic::Status) -> Error {
        DapiClientError::Transport(TransportError::Grpc(status)).into()
    }

    /// Whether the node was asked last or ran out the node list, its word does not show the
    /// transition was refused.
    #[test]
    fn should_give_drives_text_and_stay_unconfirmed_for_a_check_tx_drive_failed_to_evaluate() {
        let transport = || TransportError::Grpc(failed_check_tx(TEXT));
        for error in [
            DapiClientError::Transport(transport()),
            DapiClientError::NoAvailableAddressesToRetry(Box::new(transport())),
        ] {
            let error = Error::from(error);
            assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
            assert!(
                error
                    .to_string()
                    .ends_with(&format!("Drive internal error: {TEXT}")),
                "{error}"
            );
        }
    }

    #[test]
    fn should_keep_the_text_of_other_internal_statuses() {
        let envelope = drive_info(TEXT);
        // A JSON-RPC error carries the same text, but says nothing about admission.
        for (code, message) in [(-32603, envelope.as_str()), (13, "plain text")] {
            let error = converted(internal_status(code, message));
            assert!(
                matches!(&error, Error::DriveInternalError(text) if text == message),
                "{error:?}"
            );
        }
    }
}

#[cfg(test)]
mod unconfirmed_top_up_tests {
    use super::*;
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::state::address_funds::AddressInvalidNonceError;
    use std::error::Error as StdError;

    #[test]
    fn should_preserve_unconfirmed_source_without_authorizing_a_retry() {
        for source in [
            Error::TimeoutReached(Duration::from_secs(1), "wait timed out".into()),
            Error::InvalidProvedResponse("unexpected identity in proof".into()),
            Error::Protocol(ProtocolError::ConsensusError(Box::new(
                AddressInvalidNonceError::new(PlatformAddress::P2pkh([7; 20]), 1, 2).into(),
            ))),
        ] {
            let expected = source.to_string();
            let error = Error::StateTransitionResultUnconfirmed(Box::new(source));
            assert_eq!(StdError::source(&error).unwrap().to_string(), expected);
            assert!(!error.can_retry());
            assert!(error.consensus_error().is_none());
        }
    }
}
