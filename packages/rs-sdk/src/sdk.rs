//! [Sdk] entrypoint to Dash Platform.

use crate::error::{Error, StaleNodeError};
use crate::internal_cache::NonceCache;
use crate::mock::MockResponse;
#[cfg(feature = "mocks")]
use crate::mock::{provider::GrpcContextProvider, MockDashPlatformSdk};
use crate::platform::emergency_switches::LastSwitchesRead;
use crate::platform::transition::own_submissions::{OwnSubmission, OwnSubmissions};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::types::epoch::resolve_current_epoch;
use crate::platform::Identifier;
use arc_swap::ArcSwap;
use dapi_grpc::mock::Mockable;
use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dapi_grpc::platform::VersionedGrpcResponse;
#[cfg(not(target_arch = "wasm32"))]
use dapi_grpc::tonic::transport::Certificate;
#[cfg(feature = "mocks")]
use dash_context_provider::MockContextProvider;
use dash_context_provider::{ContextProvider, ContextProviderError};
use dpp::bincode;
use dpp::bincode::error::DecodeError;
use dpp::dashcore::Network;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::prelude::IdentityNonce;
#[cfg(feature = "mocks")]
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::grovedb::operations::proof::GroveDBProof;
use drive_proof_verifier::FromProof;
#[cfg(feature = "mocks")]
use drive_proof_verifier::{RefusalStateVerification, StateBeforeBlockVerification};
pub use http::Uri;
#[cfg(feature = "mocks")]
use rs_dapi_client::mock::MockDapiClient;
#[cfg(not(target_arch = "wasm32"))]
use rs_dapi_client::transport::Socks5Proxy;
pub use rs_dapi_client::Address;
pub use rs_dapi_client::AddressBanInfo;
pub use rs_dapi_client::AddressList;
pub use rs_dapi_client::RequestSettings;
use rs_dapi_client::{
    transport::TransportRequest, DapiClient, DapiClientError, DapiRequestExecutor, ExecutionResult,
};
use std::fmt::Debug;
use std::future::Future;
#[cfg(feature = "mocks")]
use std::num::NonZeroUsize;
#[cfg(any(feature = "mocks", not(target_arch = "wasm32")))]
use std::path::Path;
#[cfg(feature = "mocks")]
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{atomic, Arc};
#[cfg(feature = "mocks")]
use tokio::sync::{Mutex, MutexGuard};
#[cfg(all(feature = "mocks", not(target_arch = "wasm32")))]
use tokio::task::coop::unconstrained;
use tokio_util::sync::{CancellationToken, WaitForCancellationFuture};
use zeroize::Zeroizing;

#[cfg(all(test, feature = "mocks"))]
mod block_query_tests;
#[cfg(all(test, feature = "mocks"))]
mod contracts_not_held_tests;
#[cfg(all(test, feature = "mocks"))]
mod document_query_shape_tests;
#[cfg(all(test, feature = "mocks"))]
mod identity_discovery_tests;
mod protocol_gate;
#[cfg(all(test, feature = "mocks"))]
mod protocol_gate_tests;
#[cfg(all(test, feature = "mocks"))]
pub(crate) mod put_test_support;
pub(crate) mod quorum_key;
#[cfg(all(test, feature = "mocks"))]
mod signed_version_tests;
#[cfg(all(test, feature = "mocks"))]
mod verified_provider_tests;

/// A local view of the authenticated network observation and this SDK's version tables.
/// This is informational: a newer network version does not disable operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolVersionInfo {
    /// Highest fresh, proof-and-signature-verified version, or no observation yet.
    pub verified_version: Option<u32>,
    /// Version table currently used to build operations (possibly pinned).
    pub effective_version: u32,
    /// Highest protocol version whose tables are included in this SDK.
    pub maximum_supported_version: u32,
    /// Whether the authenticated network observation exceeds the known tables.
    pub newer_protocol_available: bool,
}

impl ProtocolVersionInfo {
    /// Whether the network carries out a purchase at a price of 0: what is priced at 0, a
    /// document or a token, is then free to anyone who may buy it, for the fees alone.
    ///
    /// `Some(false)` is no proof that every such purchase fails: below protocol version 16 one
    /// goes through where the buyer owes a purchase action fee, which merges with the price.
    ///
    /// Judged by the verified version, not by the one this SDK builds with: the network
    /// decides what becomes of a purchase, and an SDK pinned below it can still send one.
    /// A version newer than this build knows carries it out. `None` before any verified
    /// answer, so not knowing never reads as either answer.
    pub fn zero_price_is_free(&self) -> Option<bool> {
        // The SDK never reports 0 as verified; a caller that builds this itself could
        let verified = self.verified_version.filter(|version| *version != 0);
        verified.map(|version| {
            // Generation 0 fails to estimate the removal of 0 credits from the buyer, so the
            // purchase ends in an internal error (protocol version 16, note 60).
            PlatformVersion::get(version).map_or(true, |platform_version| {
                let update = &platform_version.drive.methods.identity.update;
                update.remove_from_identity_balance >= 1
            })
        })
    }
}

/// Metadata needed to select the rules for interpreting a proved response.
/// Reading it does not authenticate it or update the SDK's stored version.
pub trait ProofResponseMetadata {
    /// Read the response metadata before proof and signature verification.
    fn response_metadata(&self) -> Result<&ResponseMetadata, drive_proof_verifier::Error>;
}

impl<T: VersionedGrpcResponse> ProofResponseMetadata for T {
    fn response_metadata(&self) -> Result<&ResponseMetadata, drive_proof_verifier::Error> {
        self.metadata()
            .map_err(|error| drive_proof_verifier::Error::ResponseDecodeError {
                error: error.to_string(),
            })
    }
}

/// Whether a verifier error is a failure to read what a proof holds: its envelope, its
/// GroveDB proof, the state it proves, or an object decoded from it. A build older than the
/// network's protocol version fails this way on forms that version introduced. An answer
/// without a proof, one whose signature is refused, or one whose response around the proof
/// does not decode, does not: that is its node's fault whatever the network runs.
///
/// A GroveDB proof that does not verify counts whatever the reason GroveDB gives, a hash
/// that does not match included. Each protocol version selects its GroveDB version, which
/// decides the proof layout and what a node's hash covers, so an honest proof of a newer
/// version can fail this build's hash check as a forged one does, and this build cannot
/// tell the two apart.
fn may_be_an_unreadable_format(error: &drive_proof_verifier::Error) -> bool {
    matches!(
        error,
        drive_proof_verifier::Error::DriveError { .. }
            | drive_proof_verifier::Error::GroveDBError { .. }
            | drive_proof_verifier::Error::ProtocolError { .. }
    ) || error.is_undecodable_grovedb_proof_envelope()
}

/// Select proof rules without weakening the SDK's stored version.
///
/// Document query verifiers also require the answer to be signed at the selected
/// version.
pub(crate) fn verifier_version(
    stored: &'static PlatformVersion,
    signed: u32,
) -> &'static PlatformVersion {
    if signed <= stored.protocol_version {
        return stored;
    }

    // The quorum signature binds metadata.protocol_version as StateId.app_version.
    // Selecting interpretation rules before authentication cannot accept a false
    // version claim: its signature must still verify before metadata is learned.
    match (signed <= PlatformVersion::latest().protocol_version)
        .then(|| PlatformVersion::get(signed))
    {
        Some(Ok(version)) => version,
        _ => {
            let newest = PlatformVersion::latest();
            tracing::debug!(
                signed_protocol_version = signed,
                stored_protocol_version = stored.protocol_version,
                verifier_protocol_version = newest.protocol_version,
                "unverified protocol version is unknown; selecting newest known verifier table"
            );
            newest
        }
    }
}

/// How many data contracts fit in the cache.
pub const DEFAULT_CONTRACT_CACHE_SIZE: usize = 100;
/// How many token configs fit in the cache.
pub const DEFAULT_TOKEN_CONFIG_CACHE_SIZE: usize = 100;
/// How many quorum public keys fit in the cache.
pub const DEFAULT_QUORUM_PUBLIC_KEYS_CACHE_SIZE: usize = 100;
/// Per-network *default* seed used only when an unpinned SDK has no explicit
/// initial version.
///
/// Every network seeds at protocol version 14, the version mainnet and testnet
/// run and the lowest a development network may still run. A lower seed has the
/// SDK build state transitions in a version those networks no longer accept
/// until a proved read has ratcheted it. Proved reads can use a newer version
/// named in their signed response metadata even when the SDK starts with a lower
/// seed; the stored version ratchets only after proof and signature verification.
///
/// This is a startup default, not the oldest version a chain can run: a local
/// chain can still be at protocol version 13. The stored version is never
/// lowered, so against such a chain an SDK left at this default fails proved
/// document reads with [`Error::Config`], their answers being signed below it.
/// Seed it with [`SdkBuilder::with_initial_version`] at 13 to keep auto-detect,
/// or pin it with [`SdkBuilder::with_version`].
///
/// Not a runtime clamp: [`SdkBuilder::with_initial_version`] can seed an unpinned
/// SDK *below* this value (no construction-time floor), and auto-detect
/// ([`Sdk::maybe_update_protocol_version`]) only ratchets the stored version
/// *upward* via `fetch_max` when the network reports a newer one.
pub const fn min_protocol_version(network: Network) -> u32 {
    match network {
        Network::Mainnet | Network::Testnet | Network::Devnet | Network::Regtest => {
            dpp::version::v14::PROTOCOL_VERSION_14
        }
    }
}

/// Called with the new protocol version each time auto-detect ratchets it
/// upward. See [`SdkBuilder::with_protocol_version_observer`].
pub type ProtocolVersionObserver = Arc<dyn Fn(u32) + Send + Sync>;

/// Default signed-metadata freshness window for network SDKs.
const DEFAULT_METADATA_TIME_TOLERANCE_MS: u64 = 31 * 60 * 1000;

/// The default request settings for the SDK, used when the user does not provide any.
///
/// Use [SdkBuilder::with_settings] to set custom settings.
const DEFAULT_REQUEST_SETTINGS: RequestSettings = RequestSettings {
    retries: Some(3),
    timeout: None,
    ban_failed_address: None,
    ban_busy_address: None,
    connect_timeout: None,
    max_decoding_message_size: None,
    outside_active_set: None,
};

/// Build the default DAPI bootstrap address list for `network` from
/// [`dash_network_seeds`].
///
/// The seed lists are single-source-of-truth, weekly-refreshed upstream in
/// `rust-dashcore`. We filter to Evo (HPMN) masternodes — the only ones that
/// run Dash Platform — and build `https://<ip>:<platform_http_port>` URIs.
/// The Core port on `seed.address` is intentionally discarded: DAPI clients
/// need the platform HTTP port, not the Core P2P port.
///
/// Malformed upstream entries are silently skipped rather than panicking;
/// the DAPI client handles retry/rotation across the remaining addresses.
///
/// Seeds whose recorded Platform TLS probe shows a certificate that this
/// client's rustls stack would deterministically reject (`Expired`,
/// `SelfSigned`, `Untrusted`) are skipped: every connect to them fails the
/// handshake, so keeping them in rotation only costs retry/ban churn.
/// `NoHandshake` is skipped only when the probe's TCP connect succeeded
/// (`reachable == Ok`) — the prober also stamps `NoHandshake` on TCP
/// timeouts and probe-budget expiry, which are transient conditions best
/// left to runtime banning. `Valid` and `Unknown` (not probed) are kept. If the
/// filter would empty the list (e.g. a seed file with all-stale probes),
/// it falls back to the unfiltered set so the client can still bootstrap
/// and let runtime banning sort it out.
///
/// ## Panics
///
/// Panics on networks other than `Mainnet` and `Testnet` — no upstream
/// seed list exists for devnet/regtest.
fn default_address_list_for_network(network: Network) -> AddressList {
    if !matches!(network, Network::Mainnet | Network::Testnet) {
        panic!("default address list is only available for mainnet and testnet");
    }

    let seeds = dash_network_seeds::evo_seeds(network);
    let filtered = address_list_from_seeds(&seeds, true);
    if filtered.is_empty() {
        tracing::warn!(
            ?network,
            "all seed entries have failing TLS probes; falling back to unfiltered seed list"
        );
        return address_list_from_seeds(&seeds, false);
    }
    filtered
}

/// Whether a seed's recorded Platform TLS probe is a failure this client
/// would deterministically reproduce on every connect. `NoHandshake` is
/// also stamped by the prober on TCP timeout / probe-budget expiry, which
/// are transient — it only counts when the probe's TCP connect itself
/// succeeded. An unprobed seed (`None` / `Unknown`) is never rejected.
fn seed_tls_deterministically_bad(platform: Option<&dash_network_seeds::PlatformStatus>) -> bool {
    use dash_network_seeds::{Reachability, SslStatus};
    let Some(platform) = platform else {
        return false;
    };
    match platform.ssl {
        SslStatus::Expired | SslStatus::SelfSigned | SslStatus::Untrusted => true,
        SslStatus::NoHandshake => platform.reachable == Reachability::Ok,
        SslStatus::Valid | SslStatus::Unknown => false,
    }
}

/// Build an [`AddressList`] of `https://<ip>:<platform_http_port>` entries
/// from `seeds`, optionally skipping seeds whose TLS probe is a
/// deterministic failure (see [`seed_tls_deterministically_bad`]).
fn address_list_from_seeds(
    seeds: &[dash_network_seeds::MasternodeSeed],
    skip_bad_tls: bool,
) -> AddressList {
    let mut list = AddressList::new();
    for seed in seeds {
        let Some(port) = seed.platform_http_port else {
            continue;
        };
        if skip_bad_tls && seed_tls_deterministically_bad(seed.platform.as_ref()) {
            continue;
        }
        let url = format!("https://{}:{}", seed.address.ip(), port);
        if let Ok(uri) = url.parse::<Uri>() {
            if let Ok(address) = Address::try_from(uri) {
                list.add(address);
            }
        }
    }
    list
}

/// Independent local height and clock anchors when a response arrives, and the protocol
/// version the SDK spoke then.
#[derive(Clone, Copy)]
pub(crate) struct MetadataArrival {
    height: u64,
    time_ms: u64,
    /// A response that waits for a data contract is verified with the rules it would have been
    /// verified with at once: the answer that brings the contract can show the SDK a newer
    /// version, and a document query is verified only at the version that signed its answer.
    pub(crate) version: &'static PlatformVersion,
}

/// Dash Platform SDK
///
/// This is the main entry point for interacting with Dash Platform.
/// It can be initialized in two modes:
/// - `Normal`: Connects to a remote Dash Platform node.
/// - `Mock`: Uses a mock implementation of Dash Platform.
///
/// Recommended method of initialization is to use [`SdkBuilder`]. There are also some helper
/// methods:
///
/// * [`SdkBuilder::new_testnet()`] Create a [SdkBuilder] that connects to testnet.
/// * [`SdkBuilder::new_mainnet()`] Create a [SdkBuilder] that connects to mainnet.
/// * [`SdkBuilder::new_mock()`] Create a mock [SdkBuilder].
/// * [`Sdk::new_mock()`] Create a mock [Sdk].
///
/// ## Thread safety
///
/// Sdk is thread safe and can be shared between threads.
/// It uses internal locking when needed.
///
/// It is also safe to clone the Sdk.
///
/// ## Examples
///
/// See tests/ for examples of using the SDK.
pub struct Sdk {
    /// The network that the sdk is configured for (Dash (mainnet), Testnet, Devnet, Regtest)
    pub network: Network,
    inner: SdkInstance,
    /// Use proofs when retrieving data from Platform.
    ///
    /// Enabled by default. Unsupported proof modes return a configuration error;
    /// some query paths always request proofs regardless of this setting.
    proofs: bool,

    /// Nonce cache managed exclusively by the SDK.
    pub(crate) nonce_cache: Arc<NonceCache>,

    /// The state transitions this SDK sent whose outcome it is learning or has learned; see
    /// [`Sdk::own_submission`]. Shared between clones, kept in memory only.
    pub(crate) own_submissions: Arc<OwnSubmissions>,

    /// Where the emergency switches stood when this SDK last read them, which it does itself
    /// when a node refuses a broadcast by the switch of a key type. Shared between clones.
    pub(crate) last_switches_read: Arc<LastSwitchesRead>,

    /// Context provider used by the SDK. All clones share it, so
    /// [`Sdk::set_context_provider`] on any clone replaces it for every one.
    context_provider: Arc<ArcSwap<Arc<dyn ContextProvider>>>,

    /// Protocol version number detected from the network. Shared between clones.
    protocol_version: Arc<atomic::AtomicU32>,

    /// Whether the protocol version is pinned, i.e. auto-detection from network
    /// response metadata is disabled. Set to `true` when the user explicitly calls
    /// [`SdkBuilder::with_version()`].
    version_pinned: bool,

    /// Highest protocol version seen in a response whose proof, signature and
    /// freshness were verified, or 0 before the first one. Unlike `protocol_version`
    /// it is never seeded or pinned and also records versions this build does not
    /// know: it is evidence of what the network runs, not a choice of rules. Shared
    /// between clones.
    verified_protocol_version: Arc<atomic::AtomicU32>,

    /// Highest block time in fresh, signature-verified metadata, shared between clones.
    verified_block_time_ms: Arc<atomic::AtomicU64>,

    /// Notified each time auto-detect ratchets the protocol version upward, so a
    /// host can persist the learned version and seed the next SDK with it.
    protocol_version_observer: Option<ProtocolVersionObserver>,

    /// What the last probe of the network's protocol version proved about the epoch it ran
    /// in, so that the gate does not ask again before that epoch can end, and the probe
    /// running, so that calls made meanwhile wait for its answer. Shared between clones.
    probe_hold: Arc<protocol_gate::SharedProbeHold>,

    /// Whether this clone runs a probe of the network's protocol version. An answer to the
    /// probe that cannot be read is classified without asking the network again, which
    /// would wait for the probe it belongs to.
    inside_version_probe: bool,

    /// Enforce the protocol version gate on a mock SDK, as on a network one.
    #[cfg(feature = "mocks")]
    enforce_protocol_gate_on_mock: bool,

    /// Last seen height; used to determine if the remote node is stale.
    ///
    /// This is clone-able and can be shared between threads.
    metadata_last_seen_height: Arc<atomic::AtomicU64>,

    /// How many blocks difference is allowed between the last height and the current height received in metadata.
    ///
    /// See [SdkBuilder::with_height_tolerance] for more information.
    metadata_height_tolerance: Option<u64>,

    /// How many milliseconds difference is allowed between the time received in response and current local time.
    ///
    /// See [SdkBuilder::with_time_tolerance] for more information.
    metadata_time_tolerance_ms: Option<u64>,

    /// Cancellation token; once cancelled, all pending requests should be aborted.
    pub(crate) cancel_token: CancellationToken,

    /// Global settings of dapi client
    pub(crate) dapi_client_settings: RequestSettings,

    #[cfg(feature = "mocks")]
    dump_dir: Option<PathBuf>,
}
impl Clone for Sdk {
    fn clone(&self) -> Self {
        Self {
            network: self.network,
            inner: self.inner.clone(),
            proofs: self.proofs,
            nonce_cache: Arc::clone(&self.nonce_cache),
            own_submissions: Arc::clone(&self.own_submissions),
            last_switches_read: Arc::clone(&self.last_switches_read),
            context_provider: Arc::clone(&self.context_provider),
            cancel_token: self.cancel_token.clone(),
            protocol_version: Arc::clone(&self.protocol_version),
            version_pinned: self.version_pinned,
            verified_protocol_version: Arc::clone(&self.verified_protocol_version),
            verified_block_time_ms: Arc::clone(&self.verified_block_time_ms),
            protocol_version_observer: self.protocol_version_observer.clone(),
            probe_hold: Arc::clone(&self.probe_hold),
            inside_version_probe: self.inside_version_probe,
            #[cfg(feature = "mocks")]
            enforce_protocol_gate_on_mock: self.enforce_protocol_gate_on_mock,
            metadata_last_seen_height: Arc::clone(&self.metadata_last_seen_height),
            metadata_height_tolerance: self.metadata_height_tolerance,
            metadata_time_tolerance_ms: self.metadata_time_tolerance_ms,
            dapi_client_settings: self.dapi_client_settings,
            #[cfg(feature = "mocks")]
            dump_dir: self.dump_dir.clone(),
        }
    }
}

impl Debug for Sdk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.inner {
            SdkInstance::Dapi { dapi, .. } => f
                .debug_struct("Sdk")
                .field("dapi", dapi)
                .field("proofs", &self.proofs)
                .finish(),
            #[cfg(feature = "mocks")]
            SdkInstance::Mock { mock, .. } => f
                .debug_struct("Sdk")
                .field("mock", mock)
                .field("proofs", &self.proofs)
                .finish(),
        }
    }
}

/// Internal Sdk instance.
///
/// This is used to store the actual Sdk instance, which can be either a real Sdk or a mock Sdk.
/// We use it to avoid exposing internals defined below to the public.
#[derive(Debug, Clone)]
enum SdkInstance {
    /// Real Sdk, using DAPI with gRPC transport
    Dapi {
        /// DAPI client used to communicate with Dash Platform.
        dapi: DapiClient,
    },
    /// Mock SDK
    #[cfg(feature = "mocks")]
    Mock {
        /// Mock DAPI client used to communicate with Dash Platform.
        ///
        /// Dapi client is wrapped in a tokio [Mutex](tokio::sync::Mutex) as it's used in async context.
        dapi: Arc<Mutex<MockDapiClient>>,
        /// Mock SDK implementation processing mock expectations and responses.
        mock: Arc<Mutex<MockDashPlatformSdk>>,
        address_list: AddressList,
    },
}

impl Sdk {
    /// Initialize Dash Platform SDK in mock mode.
    ///
    /// This is a helper method that uses [`SdkBuilder`] to initialize the SDK in mock mode.
    ///
    /// See also [`SdkBuilder`].
    pub fn new_mock() -> Self {
        SdkBuilder::default()
            .build()
            .expect("mock should be created")
    }

    /// Return freshness criteria (height tolerance and time tolerance) for given request method.
    ///
    /// Note that if self.metadata_height_tolerance or self.metadata_time_tolerance_ms is None,
    /// respective tolerance will be None regardless of method, to allow disabling staleness checks globally.
    fn freshness_criteria(&self, method_name: &str) -> (Option<u64>, Option<u64>) {
        match method_name {
            // A one-block-old address nonce can cause the next signed spend to fail.
            "get_addresses_infos" | "get_address_info" => (
                self.metadata_height_tolerance.map(|_| 0),
                self.metadata_time_tolerance_ms,
            ),
            "get_addresses_trunk_state" | "get_addresses_branch_state" => (
                // Address synchronization checkpoints can lag the latest
                // Platform height. Prefer their signed time when available,
                // but retain the independently trusted height floor for the
                // explicitly supported height-only configuration.
                self.metadata_time_tolerance_ms
                    .is_none()
                    .then_some(self.metadata_height_tolerance)
                    .flatten(),
                self.metadata_time_tolerance_ms
                    .map(|configured| configured.min(DEFAULT_METADATA_TIME_TOLERANCE_MS)),
            ),
            _ => (
                self.metadata_height_tolerance,
                self.metadata_time_tolerance_ms,
            ),
        }
    }

    /// Check that response metadata is fresh: its time within the time tolerance, and
    /// its height not too far below the highest height seen so far.
    ///
    /// Pass only the metadata of an answer whose proof and quorum signature were
    /// verified: its height raises the height every later answer is checked against,
    /// for this SDK and its clones.
    ///
    /// Protocol versions are learned only from answers the SDK verified itself, so
    /// this changes neither [`Self::version`] nor the network version the SDK has
    /// verified, whatever `metadata.protocol_version` says.
    pub fn verify_response_metadata(
        &self,
        method_name: &str,
        metadata: &ResponseMetadata,
    ) -> Result<(), Error> {
        self.check_response_freshness_as_of(method_name, metadata, None)
    }

    /// Check the freshness of `metadata` ([`Self::verify_response_metadata`]), with
    /// optional arrival-time height and clock anchors, and learn its protocol version
    /// as the stored one, without recording it as verified.
    #[cfg(any(test, feature = "mocks"))]
    pub(crate) fn verify_response_metadata_as_of(
        &self,
        method_name: &str,
        metadata: &ResponseMetadata,
        arrival: Option<MetadataArrival>,
    ) -> Result<(), Error> {
        self.check_response_freshness_as_of(method_name, metadata, arrival)?;
        self.maybe_update_protocol_version(metadata.protocol_version);
        Ok(())
    }

    /// Check that response metadata is fresh, with optional arrival-time height
    /// and clock anchors. A response verified after fetching its quorum key is
    /// not made stale by the client's wait or by newer responses accepted while
    /// it waited.
    fn check_response_freshness_as_of(
        &self,
        method_name: &str,
        metadata: &ResponseMetadata,
        arrival: Option<MetadataArrival>,
    ) -> Result<(), Error> {
        let (metadata_height_tolerance, metadata_time_tolerance_ms) =
            self.freshness_criteria(method_name);
        // Check the independent local-clock anchor before mutating the
        // response-derived height high-water mark.
        if let Some(time_tolerance) = metadata_time_tolerance_ms {
            let now = arrival
                .map(|arrival| arrival.time_ms)
                .unwrap_or_else(|| chrono::Utc::now().timestamp_millis() as u64);
            verify_metadata_time(metadata, now, time_tolerance)?;
        };
        if let Some(height_tolerance) = metadata_height_tolerance {
            verify_metadata_height(
                metadata,
                height_tolerance,
                Arc::clone(&(self.metadata_last_seen_height)),
                arrival.map(|arrival| arrival.height),
            )?;
        };

        Ok(())
    }

    /// Learn the protocol version of a fresh response whose proof and signature
    /// were verified: record it as verified, then raise the stored version.
    ///
    /// In that order, whatever reads the raised stored version also reads the
    /// verified version that raised it (the stored version is raised with
    /// `Release` and read with `Acquire`), so a document query refused at the
    /// new version is classified with the evidence for it.
    fn learn_verified_protocol_version(&self, protocol_version: u32) {
        self.record_verified_protocol_version(protocol_version);
        self.maybe_update_protocol_version(protocol_version);
    }

    /// Record the protocol version of a fresh response whose proof and signature
    /// were verified. Never lowers it; unknown versions are recorded too.
    fn record_verified_protocol_version(&self, protocol_version: u32) {
        self.verified_protocol_version
            .fetch_max(protocol_version, Ordering::Relaxed);
    }

    /// Accept the metadata of a response whose proof and signature were
    /// verified: check it is fresh and learn its protocol version.
    ///
    /// Security invariant: call this only after the proof and its signature
    /// were verified. It ratchets the protocol version from
    /// `metadata.protocol_version`, which must not come from unverified
    /// metadata.
    pub(crate) fn accept_verified_metadata(
        &self,
        method_name: &str,
        metadata: &ResponseMetadata,
        arrival: Option<MetadataArrival>,
    ) -> Result<(), Error> {
        if metadata.protocol_version > self.protocol_version_number()
            && PlatformVersion::get(metadata.protocol_version).is_err()
        {
            tracing::warn!(
                signed_protocol_version = metadata.protocol_version,
                stored_protocol_version = self.protocol_version_number(),
                verifier_protocol_version = PlatformVersion::latest().protocol_version,
                "authenticated network protocol version is unknown; using newest known verifier table"
            );
        }
        self.check_response_freshness_as_of(method_name, metadata, arrival)
            .inspect_err(|err| {
                tracing::warn!(%err, method = method_name, "received response with stale metadata; try another server");
            })?;
        self.verified_block_time_ms
            .fetch_max(metadata.time_ms, Ordering::Relaxed);
        self.learn_verified_protocol_version(metadata.protocol_version);
        Ok(())
    }

    /// Turn a proof verifier error into an SDK error.
    ///
    /// A verified result that cannot be returned as the requested type
    /// ([`drive_proof_verifier::Error::UnusableVerifiedResult`]) has its metadata accepted as
    /// a verified answer's: a fresh answer fails as [`Error::InvalidRequest`], one outside the
    /// height or time tolerance as stale. So does one holding a document with properties
    /// the client's contract does not know ([`drive_proof_verifier::Error::StaleDataContract`]), which fails as
    /// [`Error::StaleDataContract`] when fresh.
    ///
    /// Document queries are verified only at the protocol version that signed the
    /// answer ([`drive_proof_verifier::Error::ProofProtocolVersionMismatch`]). An answer
    /// signed below the SDK's version is classified by what verified answers have shown:
    /// * the network runs the SDK's version: the node is behind, so the error stays
    ///   [`Error::Proof`], the request moves to another node and this one is banned;
    /// * nothing has shown it yet: the SDK may be pinned, seeded or persisted ahead of its
    ///   network, where every node would be refused and banned alike, so the error is
    ///   [`StaleNodeError::ProtocolVersion`]: the request moves to another node and none is
    ///   banned, and a query whose every attempt ends so fails with [`Error::Config`]. An
    ///   answer outside the height or time tolerance still fails as stale
    ///   ([`StaleNodeError::Height`], [`StaleNodeError::Time`]), so a node that stopped
    ///   following the network is banned: answers from nodes keeping up with the network
    ///   are fresh.
    ///
    /// An answer naming no protocol version is malformed, whatever the network runs: it stays
    /// [`Error::Proof`] and its node is banned.
    ///
    /// An answer that needs data contracts the client does not hold
    /// ([`ContextProviderError::DataContractsNotHeld`]) is no fault of its node, unless it is
    /// outside the height or time tolerance: then it fails as stale.
    ///
    /// An answer this build could not read is classified by whether it can be expected to
    /// read it ([`Self::classify_unverified_answer`]): on a network proven to run a protocol
    /// version newer than this build knows, its node is not banned.
    ///
    /// `metadata` is the response's, not yet verified, and `arrival` the SDK's anchors when
    /// it arrived.
    fn classify_verifier_error(
        &self,
        error: drive_proof_verifier::Error,
        method_name: &str,
        metadata: Option<&ResponseMetadata>,
        arrival: MetadataArrival,
    ) -> Error {
        if matches!(
            error,
            drive_proof_verifier::Error::UnusableVerifiedResult { .. }
                | drive_proof_verifier::Error::StaleDataContract { .. }
        ) {
            // Raised only once the proof and its signature verified, so the metadata is
            // verified too. It is accepted as any verified answer's is: an answer from a
            // state the network has left behind fails as stale, and its node is banned,
            // instead of ending the request with a result fresh nodes may not prove.
            return match metadata {
                Some(metadata) => {
                    match self.accept_verified_metadata(method_name, metadata, Some(arrival)) {
                        Ok(()) => error.into(),
                        Err(stale) => stale,
                    }
                }
                None => Error::Proof(error),
            };
        }
        if let drive_proof_verifier::Error::ProofProtocolVersionMismatch { signed, verifier } =
            error
        {
            // An answer naming no protocol version is malformed whatever the network runs,
            // so its node is not spared.
            if signed != 0
                && signed < verifier
                && self.verified_protocol_version.load(Ordering::Relaxed) < verifier
            {
                if let Some(metadata) = metadata {
                    if let Err(stale) =
                        self.check_unverified_freshness(method_name, metadata, arrival)
                    {
                        return stale;
                    }
                }
                return StaleNodeError::ProtocolVersion {
                    expected_protocol_version: verifier,
                    received_protocol_version: signed,
                }
                .into();
            }
        }
        if matches!(
            error,
            drive_proof_verifier::Error::ContextProviderError(
                ContextProviderError::DataContractsNotHeld { .. }
            )
        ) {
            // The answer is verified once its contracts were fetched, and it is refused then if
            // it is stale. So it is refused now: nothing is fetched for an answer the network
            // has left behind, and another node is asked.
            if let Some(metadata) = metadata {
                if let Err(stale) = self.check_unverified_freshness(method_name, metadata, arrival)
                {
                    return stale;
                }
            }
        }
        match error.into() {
            Error::Proof(error) => {
                self.classify_unverified_answer(error, method_name, metadata, arrival)
            }
            error => error,
        }
    }

    /// Classify an answer that failed verification by whether this build can be expected to
    /// read it.
    ///
    /// A protocol upgrade can store and prove state in forms an older build cannot read: a
    /// new stored contract format, a new GroveDB element type, a new proof layout. On a
    /// network running a protocol version newer than this build knows, such an answer fails
    /// alike from every node, and banning them would empty the pool for the requests this
    /// build still reads. So once a verified answer has shown the network running a version
    /// this build does not know, an answer naming such a version that this build could not
    /// read ([`may_be_an_unreadable_format`]) is [`StaleNodeError::NewerProtocolVersion`]:
    /// the request moves to another node and none is banned, and a request whose every
    /// attempt ends so fails with [`Error::Config`].
    ///
    /// The answer's metadata is not verified, so it does not decide alone: before a verified
    /// answer has shown the newer version, a node naming one is banned as for any unusable
    /// proof ([`Self::classify_refused_answer`] asks the network first). An answer naming a
    /// version this build knows comes from a node behind that network, or is unusable for
    /// another reason, and an answer outside the height or time tolerance is stale: their
    /// nodes are banned. So is the node of an answer that fails in any other way, such as
    /// one without a proof or with a refused signature, whatever the network runs.
    fn classify_unverified_answer(
        &self,
        error: drive_proof_verifier::Error,
        method_name: &str,
        metadata: Option<&ResponseMetadata>,
        arrival: MetadataArrival,
    ) -> Error {
        let supported = PlatformVersion::latest().protocol_version;
        let network = self.verified_protocol_version.load(Ordering::Relaxed);
        let Some(metadata) = metadata.filter(|metadata| {
            may_be_an_unreadable_format(&error)
                && metadata.protocol_version > supported
                && network > supported
        }) else {
            return Error::Proof(error);
        };
        if let Err(stale) = self.check_unverified_freshness(method_name, metadata, arrival) {
            return stale;
        }
        StaleNodeError::NewerProtocolVersion {
            supported_protocol_version: supported,
            network_protocol_version: network,
            error: Box::new(error),
        }
        .into()
    }

    /// Turn a proof verifier error into an SDK error ([`Self::classify_verifier_error`]),
    /// asking the network for its protocol version first when the answer could not be read
    /// and names a version newer than this build knows, while no verified answer has shown
    /// such a version ([`Self::probe_for_newer_network`]).
    ///
    /// The version an unverified answer names is a reason to ask, not evidence. Without the
    /// question, an SDK whose first request meets a form it cannot read would ban each node
    /// it asks, and might have none left to learn the network's version from.
    pub(crate) async fn classify_refused_answer(
        &self,
        error: drive_proof_verifier::Error,
        method_name: &str,
        metadata: Option<&ResponseMetadata>,
        arrival: MetadataArrival,
    ) -> Error {
        let supported = PlatformVersion::latest().protocol_version;
        if may_be_an_unreadable_format(&error)
            && metadata.is_some_and(|metadata| metadata.protocol_version > supported)
            && self.verified_protocol_version.load(Ordering::Relaxed) <= supported
        {
            self.probe_for_newer_network().await;
        }
        self.classify_verifier_error(error, method_name, metadata, arrival)
    }

    /// Check that metadata whose proof was not verified is fresh as of `arrival`, without
    /// learning anything from it: the height mark is compared with, never raised.
    fn check_unverified_freshness(
        &self,
        method_name: &str,
        metadata: &ResponseMetadata,
        arrival: MetadataArrival,
    ) -> Result<(), Error> {
        let (height_tolerance, time_tolerance) = self.freshness_criteria(method_name);
        if let Some(tolerance) = time_tolerance {
            verify_metadata_time(metadata, arrival.time_ms, tolerance)?;
        }
        if let Some(tolerance) = height_tolerance {
            check_metadata_height(metadata.height, arrival.height, tolerance)?;
        }
        Ok(())
    }

    /// The height of the latest block among the responses this SDK, or a clone of it, has
    /// accepted as fresh: the mark a later response is held to, within the height tolerance.
    /// 0 before the first response, or the trusted initial height the SDK was built with. An
    /// SDK built without a height tolerance holds responses to no mark and does not move it.
    ///
    /// For a caller that must act on evidence no older than anything it has read: a read
    /// proved at a block below this one is older than another answer this SDK already took.
    pub fn last_seen_height(&self) -> u64 {
        self.metadata_last_seen_height.load(Ordering::Acquire)
    }

    /// The SDK's height and clock anchors now, for a response that has just arrived.
    pub(crate) fn metadata_arrival(&self) -> MetadataArrival {
        MetadataArrival {
            height: self.metadata_last_seen_height.load(Ordering::Acquire),
            time_ms: chrono::Utc::now().timestamp_millis() as u64,
            version: self.version(),
        }
    }

    /// Update the stored protocol version if `received_version` is newer and known.
    ///
    /// Uses `fetch_max` so the highest version always wins under concurrent updates.
    /// The version is stored per-SDK instance (not in the process-wide global),
    /// so multiple SDK instances can track different networks independently.
    fn maybe_update_protocol_version(&self, received_version: u32) {
        if self.version_pinned {
            return;
        }

        if received_version == 0 {
            return;
        }

        let current = self.protocol_version.load(Ordering::Relaxed);

        if received_version <= current {
            return;
        }

        // Validate that we know this version before accepting it
        if PlatformVersion::get(received_version).is_err() {
            tracing::warn!(
                received_version,
                current_version = current,
                "received unknown protocol version from network; keeping current"
            );
            return;
        }

        let previous = self
            .protocol_version
            .fetch_max(received_version, Ordering::Release);
        if previous < received_version {
            tracing::info!(
                target: "dash_sdk::protocol_version",
                from = previous,
                to = received_version,
                "ratcheting protocol version upward"
            );
            if let Some(observer) = &self.protocol_version_observer {
                observer(received_version);
            }
        }
    }

    /// Eagerly teach this SDK the network's current protocol version and ratchet up to it.
    ///
    /// Issues ordinary **proven** `getEpochsInfo` queries
    /// ([`ExtendedEpochInfo::fetch_current`]) and discards the epoch payload. The
    /// protocol version those queries carry in their verified response metadata is
    /// ratcheted in by the *same* [`Self::maybe_update_protocol_version`] path
    /// every other query uses — only after proof + quorum-signature verification
    /// succeeds. Refresh therefore inherits the exact cryptographic trust of
    /// ordinary traffic; it adds no second, weaker source of truth.
    ///
    /// On a pinned SDK ([`SdkBuilder::with_version`], `version_pinned`
    /// on) this issues no request and returns the pinned version.
    ///
    /// If the fetch fails the failure is **non-fatal**: whatever version was
    /// already learned is kept — we never fall back to an unverified one. Note
    /// that [`ExtendedEpochInfo::fetch_current`] makes more than one round trip,
    /// and each verified response ratchets the version on its own. A refresh that
    /// ends in an error may therefore still have raised the stored version, and
    /// the value returned here reflects that. This is by construction: every
    /// ratchet step is proof-verified and upward-only, so a partial refresh can
    /// only ever leave the SDK closer to the network's real version.
    ///
    /// On a proofs-disabled SDK ([`SdkBuilder::with_proofs`]`(false)`) this is a
    /// no-op that returns the current version: refresh relies on a proven query,
    /// so with proofs off there is no trusted source to ratchet from.
    ///
    /// Returns the SDK's protocol version number after the (possible) ratchet.
    ///
    /// [`SdkBuilder::with_version`]: SdkBuilder::with_version
    /// [`ExtendedEpochInfo::fetch_current`]: crate::platform::fetch_current_no_parameters::FetchCurrent::fetch_current
    pub async fn refresh_protocol_version(&self) -> Result<u32, Error> {
        Ok(self.refresh_protocol_version_or_failure(None).await.0)
    }

    /// [`Self::refresh_protocol_version`], under the caller's request `settings` (the SDK's
    /// own when `None`), with the fetch's failure when it failed: why the version it leaves
    /// may not show the network's, for a caller that refuses on it.
    pub(crate) async fn refresh_protocol_version_or_failure(
        &self,
        settings: Option<RequestSettings>,
    ) -> (u32, Option<Error>) {
        if !self.prove() {
            return (self.protocol_version_number(), None);
        }
        let mut failure = None;
        if !self.version_pinned {
            if let Err(error) = resolve_current_epoch(self, settings).await {
                tracing::warn!(
                    target: "dash_sdk::protocol_version",
                    %error,
                    version = self.protocol_version_number(),
                    "proven protocol-version refresh failed; keeping the highest \
                     proof-verified version learned so far (never falling back to \
                     an unverified one)"
                );
                failure = Some(error);
            }
        }
        (self.protocol_version_number(), failure)
    }

    /// Retrieve object `O` from proof contained in `request` (of type `R`) and `response`.
    ///
    /// This method is used to retrieve objects from proofs returned by Dash Platform.
    ///
    /// ## Generic Parameters
    ///
    /// - `R`: Type of the request that was used to fetch the proof.
    /// - `O`: Type of the object to be retrieved from the proof.
    ///
    /// ## Protocol version bootstrapping
    ///
    /// Proof interpretation uses the response's signed protocol version when
    /// it is newer than the stored version, including on a pinned SDK. An
    /// unknown newer version uses the newest known verifier table with a warning.
    /// The stored version is learned only after proof and signature verification
    /// succeeds, and is never lowered; a pin still governs construction. Some
    /// requests also need a verified network version before they use a newer
    /// request version (see
    /// [`QuerySettings::verified_protocol_version`](crate::platform::QuerySettings::verified_protocol_version)).
    /// Document query answers signed below the stored version are not verified:
    /// they fail with [`Error::Proof`] once a verified answer has shown the network
    /// running the stored version, and before that with
    /// [`StaleNodeError::ProtocolVersion`], which the retry loop moves past without
    /// banning the node, or as stale when outside the height or time tolerance.
    pub(crate) async fn parse_proof_with_metadata_and_proof<R, O: FromProof<R> + MockResponse>(
        &self,
        request: O::Request,
        response: O::Response,
        method_name: &'static str,
        arrival: MetadataArrival,
    ) -> Result<(Option<O>, ResponseMetadata, Proof), Error>
    where
        O::Request: Mockable + Clone,
        O::Response: Clone + ProofResponseMetadata,
    {
        let provider = self
            .context_provider()
            .ok_or(drive_proof_verifier::Error::ContextProviderNotSet)?;

        match self.inner {
            SdkInstance::Dapi { .. } => {
                self.verify_fetching_quorum_key::<R, O>(
                    request,
                    response,
                    &provider,
                    method_name,
                    arrival,
                )
                .await
            }
            #[cfg(feature = "mocks")]
            SdkInstance::Mock { ref mock, .. } => {
                let metadata = response.response_metadata().ok().cloned();
                // The mock is released before the error is classified, which may ask it
                // for the network's version.
                let parsed = lock_mock(mock).await.parse_proof_with_metadata(
                    request,
                    response,
                    arrival.version,
                );
                let (verified, from_expectation) = match parsed {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        return Err(self
                            .classify_refused_answer(error, method_name, metadata.as_ref(), arrival)
                            .await)
                    }
                };
                if from_expectation {
                    // An expectation's metadata is made up, not verified: it moves
                    // the stored version as a real answer would, but is no evidence
                    // of what a network serves. Recording it would also change the
                    // request versions later fetches send, and so the keys of
                    // expectations registered before this fetch.
                    self.verify_response_metadata_as_of(method_name, &verified.1, None)?;
                } else {
                    // Proof and signature verification (the `?`) must precede this
                    // call; see `accept_verified_metadata`.
                    self.accept_verified_metadata(method_name, &verified.1, Some(arrival))?;
                }
                Ok(verified)
            }
        }
    }

    /// Return [ContextProvider] used by the SDK.
    ///
    /// This is the provider installed when called; a later
    /// [`Sdk::set_context_provider`] does not change it.
    pub fn context_provider(&self) -> Option<impl ContextProvider> {
        Some(Arc::clone(&**self.context_provider.load()))
    }

    /// The installed [ContextProvider] as its shared pointer, so a caller can
    /// tell whether [`Sdk::set_context_provider`] replaced it since.
    pub fn context_provider_arc(&self) -> Arc<dyn ContextProvider> {
        Arc::clone(&**self.context_provider.load())
    }

    /// Returns a mutable reference to the `MockDashPlatformSdk` instance.
    ///
    /// Use returned object to configure mock responses with methods like `expect_fetch`.
    ///
    /// # Panics
    ///
    /// Panics when:
    ///
    /// * the `self` instance is not a `Mock` variant,
    /// * the `self` instance is in use by another thread.
    #[cfg(feature = "mocks")]
    pub fn mock(&mut self) -> MutexGuard<'_, MockDashPlatformSdk> {
        if let Sdk {
            inner: SdkInstance::Mock { ref mock, .. },
            ..
        } = self
        {
            mock.try_lock()
                .expect("mock sdk is in use by another thread and cannot be reconfigured")
        } else {
            panic!("not a mock")
        }
    }

    #[cfg(feature = "mocks")]
    pub(crate) async fn take_mock_batch_snapshot(
        &self,
        id: &[u8; 32],
    ) -> Option<(
        StateTransitionProofOutcome,
        ResponseMetadata,
        StateBeforeBlockVerification,
    )> {
        match &self.inner {
            SdkInstance::Mock { mock, .. } => lock_mock(mock).await.batch_snapshots.remove(id),
            SdkInstance::Dapi { .. } => None,
        }
    }

    /// The stubbed reading of the state around the block of the refusal of transaction `id`,
    /// when a test stubbed it: the two state proofs are not read, while the receipt and the
    /// block ids the pair names still are.
    #[cfg(feature = "mocks")]
    pub(crate) async fn take_mock_refusal_state(
        &self,
        id: &[u8; 32],
    ) -> Option<RefusalStateVerification> {
        match &self.inner {
            SdkInstance::Mock { mock, .. } => lock_mock(mock).await.refusal_states.remove(id),
            SdkInstance::Dapi { .. } => None,
        }
    }

    /// Stub the reading of the state around the block of the refusal of transaction `id` with
    /// `state`, for one wait ([`Self::take_mock_refusal_state`]).
    #[cfg(all(test, feature = "mocks"))]
    pub(crate) async fn stub_mock_refusal_state(
        &self,
        id: [u8; 32],
        state: RefusalStateVerification,
    ) {
        let SdkInstance::Mock { mock, .. } = &self.inner else {
            panic!("not a mock")
        };
        lock_mock(mock).await.refusal_states.insert(id, state);
    }

    /// The mock DAPI client, for tests that answer a request with an error, which
    /// [`MockDashPlatformSdk`] expectations cannot express.
    #[cfg(all(test, feature = "mocks"))]
    pub(crate) fn mock_dapi(&self) -> &Arc<Mutex<MockDapiClient>> {
        let SdkInstance::Mock { dapi, .. } = &self.inner else {
            panic!("not a mock")
        };
        dapi
    }

    /// Get or fetch identity nonce, querying Platform when stale or absent.
    /// Treats a missing nonce as `0` before applying the optional bump; on first
    /// interaction this may return `0` or `1` depending on `bump_first`. Does not
    /// verify identity existence.
    ///
    /// # Holding a nonce
    ///
    /// With `bump_first`, the nonce is reserved for one transition: send that
    /// transition at once, or give it up. The cache's window ends 24 above the
    /// nonce Platform reports, or at 23 when Platform reports 0 (Platform
    /// stores none for an identity-contract pair before its first transition).
    /// Once the window is full and a minute passes with no new nonce handed
    /// out inside it, the cache presumes the ones Platform has not seen were
    /// abandoned and hands them out again. A transition holding one of them
    /// that Platform has not included by then can be refused, even if it was
    /// already broadcast. Until that minute is up, the cache keeps counting
    /// past the window. Platform can refuse those nonces as too far ahead, and
    /// the cache does not hold them once it starts again.
    ///
    /// A nonce asked back with [`Sdk::reuse_identity_nonce`] is handed out before a new one.
    pub async fn get_identity_nonce(
        &self,
        identity_id: Identifier,
        bump_first: bool,
        settings: Option<PutSettings>,
    ) -> Result<IdentityNonce, Error> {
        let settings = settings.unwrap_or_default();
        let nonce = self
            .nonce_cache
            .get_identity_nonce(self, identity_id, bump_first, &settings)
            .await?;

        tracing::trace!(
            identity_id = %identity_id,
            bump_first,
            nonce,
            "Fetched identity nonce"
        );

        Ok(nonce)
    }

    /// Get or fetch identity-contract nonce, querying Platform when stale or absent.
    /// Treats a missing nonce as `0` before applying the optional bump; on first
    /// interaction this may return `0` or `1` depending on `bump_first`. Does not
    /// verify identity or contract existence.
    ///
    /// How long a reserved nonce is held is described under "Holding a nonce"
    /// on [`Sdk::get_identity_nonce`].
    pub async fn get_identity_contract_nonce(
        &self,
        identity_id: Identifier,
        contract_id: Identifier,
        bump_first: bool,
        settings: Option<PutSettings>,
    ) -> Result<IdentityNonce, Error> {
        let settings = settings.unwrap_or_default();
        self.nonce_cache
            .get_identity_contract_nonce(self, identity_id, contract_id, bump_first, &settings)
            .await
    }

    /// Reserve the next identity nonce of `identity_id` (as
    /// [`Sdk::get_identity_nonce`] with a bump does), build and sign one state
    /// transition on it with `sign`, and give the nonce back when `sign`
    /// fails. The one path an SDK builder takes an identity nonce by.
    ///
    /// `sign` ends at the signature: it returns the signed transition, which
    /// the caller broadcasts afterwards, so when it fails nothing that holds
    /// the nonce reached the network, and the cache may hand the nonce out
    /// again. The give-back is a compare-and-set: it applies only while the
    /// nonce is still the newest the cache handed out for `identity_id`, so a
    /// later reservation of a concurrent builder is never rolled back; when it
    /// is not, the nonce stays unused, a gap Platform accepts and the
    /// cache's window recovery (see "Holding a nonce" on
    /// [`Sdk::get_identity_nonce`]) covers. A future dropped while `sign` runs
    /// gives nothing back: the nonce stays unused, as a failed send leaves it.
    ///
    /// The whole operation is boxed: it holds `sign`, which owns what the builder signs, beside
    /// the nonce read, and every write of the SDK awaits it.
    pub(crate) fn sign_with_identity_nonce<'a, F, Fut, T: 'a>(
        &'a self,
        identity_id: Identifier,
        settings: Option<PutSettings>,
        sign: F,
    ) -> Pin<Box<impl Future<Output = Result<T, Error>> + 'a>>
    where
        F: FnOnce(IdentityNonce) -> Fut + 'a,
        Fut: Future<Output = Result<T, Error>> + 'a,
    {
        Box::pin(async move {
            let reservation = self
                .nonce_cache
                .reserve_identity_nonce(self, identity_id, &settings.unwrap_or_default())
                .await?;
            match sign(reservation.nonce).await {
                Ok(state_transition) => Ok(state_transition),
                Err(error) => {
                    self.nonce_cache
                        .release_identity_nonce(identity_id, reservation)
                        .await;
                    Err(error)
                }
            }
        })
    }

    /// [`Sdk::sign_with_identity_nonce`] for an identity-contract nonce of
    /// `identity_id` on `contract_id` (as [`Sdk::get_identity_contract_nonce`]
    /// with a bump reserves it). The one path an SDK builder takes an
    /// identity-contract nonce by.
    pub(crate) fn sign_with_identity_contract_nonce<'a, F, Fut>(
        &'a self,
        identity_id: Identifier,
        contract_id: Identifier,
        settings: Option<PutSettings>,
        sign: F,
    ) -> Pin<Box<impl Future<Output = Result<StateTransition, Error>> + 'a>>
    where
        F: FnOnce(IdentityNonce) -> Fut + 'a,
        Fut: Future<Output = Result<StateTransition, Error>> + 'a,
    {
        // Boxed, as `sign_with_identity_nonce` is.
        Box::pin(async move {
            let reservation = self
                .nonce_cache
                .reserve_identity_contract_nonce(
                    self,
                    identity_id,
                    contract_id,
                    &settings.unwrap_or_default(),
                )
                .await?;
            match sign(reservation.nonce).await {
                Ok(state_transition) => Ok(state_transition),
                Err(error) => {
                    self.nonce_cache
                        .release_identity_contract_nonce(identity_id, contract_id, reservation)
                        .await;
                    Err(error)
                }
            }
        })
    }

    /// What this SDK, or a clone of it, knows of the state transition `transition_id` (the
    /// SHA-256 of its bytes as a block holds them, which an event subscription reports as
    /// `state_transition_hash`), when it sent that transition itself:
    ///
    /// - [`OwnSubmission::InFlight`] while a send of it, or a wait for its result, runs;
    /// - [`OwnSubmission::Executed`] once a wait returned a result that proves it executed;
    /// - `None` for every other transition: one another client sent, and one this SDK sent
    ///   whose execution it did not learn of, because the wait failed, timed out or was dropped,
    ///   or proved only the state the transition affects, or because it was sent without a wait.
    ///
    /// A client that also watches the network can use it to leave out what it did itself.
    /// The answer is advice, not proof: the record holds the last 512 transitions, lives in
    /// memory only, and forgets a transition to make room, which makes it look like someone
    /// else's. So treat `None` as news, and never take an answer as a reason to drop a
    /// change for good.
    pub fn own_submission(&self, transition_id: &[u8; 32]) -> Option<OwnSubmission> {
        self.own_submissions.get(transition_id)
    }

    /// Test-only: record a send or a wait of `transition_id` as running, as the SDK does when
    /// it sends or waits, until the returned guard is dropped (the outcome was not learned) or
    /// told that the transition executed.
    #[cfg(feature = "mocks")]
    pub fn mock_own_submission(
        &self,
        transition_id: [u8; 32],
    ) -> crate::platform::transition::own_submissions::Running {
        self.own_submissions.running(transition_id)
    }

    /// Ask that `nonce` be the identity nonce of the next state transition of `identity_id`
    /// that takes one, in place of a new one: the next [`Sdk::get_identity_nonce`] with a bump,
    /// and the next transition an SDK builder signs.
    ///
    /// For a nonce that a signed transition of the caller holds and Platform has not used,
    /// when the caller wants that transition ruled out: one a node refused when it arrived,
    /// say, which is no proof that it cannot execute later. Platform executes one transition
    /// per identity nonce. So at most one of the two executes, and once the next transition
    /// has, [`Sdk::state_transition_outcome`] proves that the first no longer can. Should the
    /// first execute before it, the next one is refused with the nonce's error and nothing of
    /// it is applied.
    ///
    /// Do not ask back the nonce of a transition that is still expected to execute: the next
    /// transition would compete with it. The SDK takes the caller's word for which transition
    /// holds the nonce. After a restart it may have handed the same number to another
    /// transition in the usual way; one that is still on its way when the nonce is asked back
    /// then shares it with the next one, and Platform refuses whichever comes second, without
    /// a fee.
    ///
    /// The nonce is handed out only while Platform still accepts it, which is read when it is
    /// handed out, and once a minute at most, however often it is asked back. A request is
    /// kept in memory, by this SDK and its clones.
    pub fn reuse_identity_nonce(&self, identity_id: Identifier, nonce: IdentityNonce) {
        self.nonce_cache.reuse_identity_nonce(identity_id, nonce);
    }

    /// Marks identity nonce cache entries as stale so they are re-fetched from
    /// Platform on the next call to [`get_identity_nonce`] or
    /// [`get_identity_contract_nonce`].
    pub async fn refresh_identity_nonce(&self, identity_id: &Identifier) {
        self.nonce_cache.refresh(identity_id).await;
    }

    /// Return [Dash Platform version](PlatformVersion) information used by this SDK.
    ///
    /// With auto-detection (default) the SDK starts at the per-network
    /// [`min_protocol_version`] (or the seed set via
    /// [`SdkBuilder::with_initial_version`]) and then tracks the network's version
    /// — auto-detection only ever ratchets *upward* (`fetch_max`). A version pinned
    /// via [`SdkBuilder::with_version()`] is returned as pinned.
    pub fn version<'v>(&self) -> &'v PlatformVersion {
        let v = self.protocol_version.load(Ordering::Acquire);
        PlatformVersion::get(v).unwrap_or_else(|_| PlatformVersion::latest())
    }

    /// Return the raw protocol version number currently used by this SDK.
    pub fn protocol_version_number(&self) -> u32 {
        self.protocol_version.load(Ordering::Acquire)
    }

    /// Read the cached verified observation without making a request.
    /// Ordinary proved queries update it even when the operation version is pinned.
    pub fn protocol_version_info(&self) -> ProtocolVersionInfo {
        let observed = self.verified_protocol_version.load(Ordering::Relaxed);
        let maximum_supported_version = PlatformVersion::latest().protocol_version;
        ProtocolVersionInfo {
            verified_version: (observed != 0).then_some(observed),
            effective_version: self.protocol_version_number(),
            maximum_supported_version,
            newer_protocol_available: observed > maximum_supported_version,
        }
    }

    // TODO: Move to settings
    /// Indicate if the sdk should request and verify proofs.
    pub fn prove(&self) -> bool {
        self.proofs
    }

    /// Build a [`QuerySettings`] borrowing this SDK's protocol version
    /// and `prove` flag.
    ///
    /// Hand the resulting context to [`crate::platform::Query::query`] when
    /// you need to encode a user-facing query into a wire `TransportRequest`
    /// without taking a full `&Sdk` dependency through the encoder layer.
    ///
    /// Its protocol version is [`Self::version`], except that an unpinned SDK on a
    /// network a verified answer showed runs a version this build does not know
    /// encodes with the newest version it knows, the rules it reads those answers with.
    pub fn query_settings(&self) -> crate::platform::QuerySettings<'_> {
        // The stored version first: a verified answer raises it only after recording its
        // version as verified (see `learn_verified_protocol_version`), so the verified
        // version read next is at least the one that raised it.
        let stored = self.version();
        let verified = self.verified_protocol_version.load(Ordering::Relaxed);
        crate::platform::QuerySettings {
            request_settings: &self.dapi_client_settings,
            protocol_version: protocol_gate::version_for_requests(
                stored,
                verified,
                self.version_pinned,
            ),
            verified_protocol_version: verified,
            prove: self.prove(),
        }
    }

    /// Set the [ContextProvider] to use.
    ///
    /// [ContextProvider] is used to access state information, like data contracts and quorum public keys.
    ///
    /// Note that this will overwrite any previous context provider. All
    /// clones of this SDK share it, so this replaces it for every clone,
    /// including clones made before the call. A proof verification already
    /// under way, including a quorum-key fetch it waits on, finishes with the
    /// provider it started with; an operation that sends several requests may
    /// use the new provider from its next request on. The new provider has
    /// only its own caches: data contracts registered with the one it
    /// replaces are not carried over.
    ///
    /// A provider that routes between sources, such as
    /// [`AdaptiveContextProvider`](dash_context_provider::AdaptiveContextProvider),
    /// routes inside itself, not in the SDK: once it is replaced, changing its
    /// mode or what is published into its SPV source slot no longer affects
    /// this SDK.
    ///
    /// # Errors
    ///
    /// [`Error::Config`], leaving the current provider in place, when the
    /// provider serves another network than this SDK's, or requires proofs
    /// and this SDK has them turned off (see [`ContextProvider::network`]
    /// and [`ContextProvider::requires_proofs`]).
    pub fn set_context_provider<C: ContextProvider + 'static>(
        &self,
        context_provider: C,
    ) -> Result<(), Error> {
        check_context_provider(&context_provider, self.network, self.proofs)?;
        self.context_provider
            .store(Arc::new(Arc::new(context_provider)));
        Ok(())
    }

    /// Returns a future that resolves when the Sdk is cancelled (e.g. shutdown was requested).
    pub fn cancelled(&self) -> WaitForCancellationFuture<'_> {
        self.cancel_token.cancelled()
    }

    /// Request shutdown of the Sdk and all related operations.
    pub fn shutdown(&self) {
        self.cancel_token.cancel();
    }

    /// Return the [DapiClient] address list
    pub fn address_list(&self) -> &AddressList {
        match &self.inner {
            SdkInstance::Dapi { dapi, .. } => dapi.address_list(),
            #[cfg(feature = "mocks")]
            SdkInstance::Mock { address_list, .. } => address_list,
        }
    }

    /// A copy of this SDK that sends every DAPI request to `address` alone.
    ///
    /// The copy shares everything else with this SDK (settings, proofs, context provider,
    /// caches); this SDK's address list is not changed, so its own requests keep rotating over
    /// its nodes. A request the node fails bans it in the copy's list only. Use it to ask one
    /// node that already holds a transition about that transition, as the privacy note of
    /// [`Sdk::state_transition_outcome`](crate::Sdk::state_transition_outcome) asks.
    pub fn scoped_to_address(&self, address: Address) -> Sdk {
        let mut addresses = AddressList::new();
        addresses.add(address);
        let mut scoped = self.clone();
        scoped.inner = match &self.inner {
            SdkInstance::Dapi { dapi } => SdkInstance::Dapi {
                dapi: dapi.with_address_list(addresses),
            },
            #[cfg(feature = "mocks")]
            SdkInstance::Mock { dapi, mock, .. } => SdkInstance::Mock {
                dapi: Arc::clone(dapi),
                mock: Arc::clone(mock),
                address_list: addresses,
            },
        };
        scoped
    }

    /// Return an owned snapshot of every DAPI address' ban state,
    /// including the reason the address was banned (when recorded).
    ///
    /// Delegates to [`AddressList::ban_info`]. Useful for diagnostics
    /// and surfacing ban state up through the platform-wallet FFI to
    /// the iOS example app.
    pub fn address_ban_info(&self) -> Vec<AddressBanInfo> {
        self.address_list().ban_info()
    }
}

/// If received metadata time differs from local time by more than `tolerance`, the remote node is considered stale.
///
/// ## Parameters
///
/// - `metadata`: Metadata of the received response
/// - `now_ms`: Current local time in milliseconds
/// - `tolerance_ms`: Tolerance in milliseconds
pub(crate) fn verify_metadata_time(
    metadata: &ResponseMetadata,
    now_ms: u64,
    tolerance_ms: u64,
) -> Result<(), Error> {
    let metadata_time = metadata.time_ms;

    // metadata_time - tolerance_ms <= now_ms <= metadata_time + tolerance_ms
    if now_ms.abs_diff(metadata_time) > tolerance_ms {
        return Err(StaleNodeError::Time {
            expected_timestamp_ms: now_ms,
            received_timestamp_ms: metadata_time,
            tolerance_ms,
        }
        .into());
    }

    tracing::trace!(
        expected_time = now_ms,
        received_time = metadata_time,
        tolerance_ms,
        "received response with valid time"
    );
    Ok(())
}

/// If current metadata height is behind previously seen height by more than `tolerance`, the remote node
///  is considered stale.
fn verify_metadata_height(
    metadata: &ResponseMetadata,
    tolerance: u64,
    last_seen_height: Arc<atomic::AtomicU64>,
    seen_height: Option<u64>,
) -> Result<(), Error> {
    let received_height = metadata.height;
    // Linearize the response at an atomic max update, then reload so a racing
    // higher response that committed before this validation completes is also
    // considered. A lower accepted response can never reduce the baseline. A
    // response that waited before this check is judged against the mark when
    // it arrived, `seen_height`, instead.
    let previous_height = last_seen_height.fetch_max(received_height, Ordering::AcqRel);
    let expected_height = seen_height
        .unwrap_or_else(|| previous_height.max(last_seen_height.load(Ordering::Acquire)));
    check_metadata_height(received_height, expected_height, tolerance)
}

/// The remote node is stale if `received_height` is behind `expected_height` by more than
/// `tolerance`.
fn check_metadata_height(
    received_height: u64,
    expected_height: u64,
    tolerance: u64,
) -> Result<(), Error> {
    if expected_height > tolerance && received_height < expected_height.saturating_sub(tolerance) {
        return Err(StaleNodeError::Height {
            expected_height,
            received_height,
            tolerance_blocks: tolerance,
        }
        .into());
    }

    tracing::trace!(
        expected_height,
        received_height,
        tolerance,
        "received response within the monotonic height window"
    );

    Ok(())
}

#[async_trait::async_trait]
impl DapiRequestExecutor for Sdk {
    async fn execute<R: TransportRequest>(
        &self,
        request: R,
        settings: RequestSettings,
    ) -> ExecutionResult<R::Response, DapiClientError> {
        match self.inner {
            SdkInstance::Dapi { ref dapi, .. } => dapi.execute(request, settings).await,
            #[cfg(feature = "mocks")]
            SdkInstance::Mock { ref dapi, .. } => {
                let dapi_guard = lock_mock(dapi).await;
                dapi_guard.execute(request, settings).await
            }
        }
    }
}

/// Lock a mock's mutex without yielding for coop budget once it holds the lock: a call
/// left unpolled there would keep the lock from every other call (tokio#8772).
#[cfg(all(feature = "mocks", not(target_arch = "wasm32")))]
async fn lock_mock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    unconstrained(mutex.lock()).await
}

/// Without a tokio runtime there is no coop budget to yield for.
#[cfg(all(feature = "mocks", target_arch = "wasm32"))]
async fn lock_mock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().await
}

/// Dash Platform SDK Builder, used to configure and [`SdkBuilder::build()`] the [Sdk].
///
/// [SdkBuilder] implements a "builder" design pattern to allow configuration of the Sdk before it is instantiated.
/// It allows creation of Sdk in two modes:
/// - `Normal`: Connects to a remote Dash Platform node.
/// - `Mock`: Uses a mock implementation of Dash Platform.
///
/// Mandatory steps of initialization in normal mode are:
///
/// 1. Create an instance of [SdkBuilder] with [`SdkBuilder::new()`]
/// 2. Configure the builder with [`SdkBuilder::with_core()`]
/// 3. Call [`SdkBuilder::build()`] to create the [Sdk] instance.
pub struct SdkBuilder {
    /// List of addresses to connect to.
    ///
    /// If `None`, a mock client will be created.
    addresses: Option<AddressList>,
    settings: Option<RequestSettings>,

    network: Network,

    core_ip: String,
    core_port: u16,
    core_user: String,
    core_password: Zeroizing<String>,

    /// If true, request and verify proofs of the responses.
    proofs: bool,

    /// Platform version to use in this Sdk; if None, the SDK will auto-detect the version
    /// from network metadata and update it as needed.
    version: Option<&'static PlatformVersion>,

    /// Whether the protocol version is pinned, i.e. the user explicitly called
    /// `with_version()`. When true, auto-detection of protocol version from network
    /// metadata is disabled.
    version_pinned: bool,

    /// See [`SdkBuilder::with_protocol_version_observer`].
    protocol_version_observer: Option<ProtocolVersionObserver>,

    /// Cache size for data contracts. Used by mock [GrpcContextProvider].
    #[cfg(feature = "mocks")]
    data_contract_cache_size: NonZeroUsize,

    /// Cache size for token configs. Used by mock [GrpcContextProvider].
    #[cfg(feature = "mocks")]
    token_config_cache_size: NonZeroUsize,

    /// Cache size for quorum public keys. Used by mock [GrpcContextProvider].
    #[cfg(feature = "mocks")]
    quorum_public_keys_cache_size: NonZeroUsize,

    /// Context provider used by the SDK.
    context_provider: Option<Arc<dyn ContextProvider>>,

    /// How many blocks difference is allowed between the last seen metadata height and the height received in response
    /// metadata.
    ///
    /// See [SdkBuilder::with_height_tolerance] for more information.
    metadata_height_tolerance: Option<u64>,

    /// How many milliseconds difference is allowed between the time received in response metadata and current local time.
    ///
    /// See [SdkBuilder::with_time_tolerance] for more information.
    metadata_time_tolerance_ms: Option<u64>,

    /// Independently trusted initial Platform height used to seed the
    /// monotonic freshness high-water mark.
    trusted_initial_height: Option<u64>,

    /// directory where dump files will be stored
    #[cfg(feature = "mocks")]
    dump_dir: Option<PathBuf>,

    /// Cancellation token; once cancelled, all pending requests should be aborted.
    pub(crate) cancel_token: CancellationToken,

    /// CA certificate to use for TLS connections.
    #[cfg(not(target_arch = "wasm32"))]
    ca_certificate: Option<Certificate>,

    /// SOCKS5 proxy every DAPI connection is tunnelled through.
    #[cfg(not(target_arch = "wasm32"))]
    proxy: Option<Socks5Proxy>,
}

impl Default for SdkBuilder {
    /// Create default SdkBuilder that will create a mock client.
    fn default() -> Self {
        Self {
            addresses: None,
            settings: None,
            network: Network::Mainnet,
            core_ip: "".to_string(),
            core_port: 0,
            core_password: "".to_string().into(),
            core_user: "".to_string(),

            proofs: true,
            metadata_height_tolerance: Some(1),
            metadata_time_tolerance_ms: None,
            trusted_initial_height: None,

            #[cfg(feature = "mocks")]
            data_contract_cache_size: NonZeroUsize::new(DEFAULT_CONTRACT_CACHE_SIZE)
                .expect("data contract cache size must be positive"),

            #[cfg(feature = "mocks")]
            token_config_cache_size: NonZeroUsize::new(DEFAULT_TOKEN_CONFIG_CACHE_SIZE)
                .expect("token config cache size must be positive"),

            #[cfg(feature = "mocks")]
            quorum_public_keys_cache_size: NonZeroUsize::new(DEFAULT_QUORUM_PUBLIC_KEYS_CACHE_SIZE)
                .expect("quorum public keys cache size must be positive"),

            context_provider: None,

            cancel_token: CancellationToken::new(),

            // No version configured; `build()` defaults to the per-network
            // `min_protocol_version` unless `with_version`/`with_initial_version`
            // sets one.
            version: None,
            version_pinned: false,
            protocol_version_observer: None,
            #[cfg(not(target_arch = "wasm32"))]
            ca_certificate: None,
            #[cfg(not(target_arch = "wasm32"))]
            proxy: None,

            #[cfg(feature = "mocks")]
            dump_dir: None,
        }
    }
}

impl SdkBuilder {
    /// Enable or disable proofs on requests.
    ///
    /// In mock/offline testing with recorded vectors, set to false to match dumps
    /// that were captured without proofs.
    /// With proofs disabled, a proved fetch ([`Fetch`](crate::platform::Fetch),
    /// [`FetchMany`](crate::platform::FetchMany)) fails without sending anything, with
    /// [`Error::Config`] or, where the read has its own check of the request,
    /// [`Error::InvalidRequest`]. Queries that force proofs and explicit unproved APIs
    /// ([`FetchUnproved`](crate::platform::FetchUnproved)) keep their own proof mode.
    pub fn with_proofs(mut self, proofs: bool) -> Self {
        self.proofs = proofs;
        self
    }
    /// Create a new SdkBuilder with provided address list.
    pub fn new(addresses: AddressList) -> Self {
        Self {
            addresses: Some(addresses),
            metadata_time_tolerance_ms: Some(DEFAULT_METADATA_TIME_TOLERANCE_MS),
            ..Default::default()
        }
    }

    /// Replace the address list on this builder.
    pub fn with_address_list(mut self, addresses: AddressList) -> Self {
        self.addresses = Some(addresses);
        self
    }

    /// Create a new SdkBuilder that will generate mock client.
    pub fn new_mock() -> Self {
        Self::default()
    }

    /// Create a new SdkBuilder instance preconfigured for testnet.
    ///
    /// This is a helper method that preconfigures [SdkBuilder] for testnet use.
    /// Use this method if you want to connect to Dash Platform testnet during development and testing
    /// of your solution.
    pub fn new_testnet() -> Self {
        let address_list = default_address_list_for_network(Network::Testnet);

        Self::new(address_list).with_network(Network::Testnet)
    }

    /// Create a new SdkBuilder instance preconfigured for mainnet (production network).
    ///
    /// This is a helper method that preconfigures [SdkBuilder] for production use.
    /// Use this method if you want to connect to Dash Platform mainnet with production-ready product.
    ///
    /// ## Panics
    ///
    /// This method panics if the mainnet configuration cannot be loaded.
    ///
    /// ## Unstable
    ///
    /// This method is unstable and can be changed in the future.
    pub fn new_mainnet() -> Self {
        let address_list = default_address_list_for_network(Network::Mainnet);

        Self::new(address_list).with_network(Network::Mainnet)
    }

    /// Configure network type.
    ///
    /// Defaults to Network::Mainnet which is mainnet.
    pub fn with_network(mut self, network: Network) -> Self {
        self.network = network;
        self
    }

    /// Configure CA certificate to use when verifying TLS connections.
    ///
    /// Used mainly for testing purposes and local networks.
    ///
    /// If not set, uses standard system CA certificates.
    ///
    /// ## Parameters
    ///
    /// - `pem_certificate`: PEM-encoded CA certificate. User must ensure that the certificate is valid.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_ca_certificate(mut self, pem_certificate: Certificate) -> Self {
        self.ca_certificate = Some(pem_certificate);
        self
    }

    /// Load CA certificate from a PEM-encoded file.
    ///
    /// This is a convenience method that reads the certificate from a file and sets it using
    /// [SdkBuilder::with_ca_certificate()].
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_ca_certificate_file(
        self,
        certificate_file_path: impl AsRef<Path>,
    ) -> std::io::Result<Self> {
        let pem = std::fs::read(certificate_file_path)?;
        let cert = Certificate::from_pem(pem);

        Ok(self.with_ca_certificate(cert))
    }

    /// Tunnel every DAPI connection through a SOCKS5 proxy.
    ///
    /// There is no fallback to a direct connection. See
    /// [DapiClient::with_proxy] for how proxy failures are handled. Core RPC
    /// connections made for [SdkBuilder::with_core] are not proxied.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_proxy(mut self, proxy: Socks5Proxy) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// Configure request settings.
    ///
    /// Tune request settings used to connect to the Dash Platform.
    ///
    /// Defaults to [`DEFAULT_REQUEST_SETTINGS`], which sets retries to 3.
    ///
    /// See [`RequestSettings`] for more information.
    pub fn with_settings(mut self, settings: RequestSettings) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Configure platform version.
    ///
    /// Select specific version of Dash Platform to use. This pins the version and
    /// disables auto-detection.
    ///
    /// The pin governs construction. Proof verification may use a newer table
    /// named in the response's quorum-signed metadata without changing the pin.
    /// Some requests also need a verified network version before they use a newer
    /// request version (see
    /// [`QuerySettings::verified_protocol_version`](crate::platform::QuerySettings::verified_protocol_version)).
    /// Document queries need answers signed at least at the pinned version: pinned
    /// above the network, they fail with [`Error::Config`] once every node the request
    /// may ask has answered below it, and no node is banned for it.
    ///
    /// The pinned version is used as-is; it is not clamped to the per-network
    /// [`min_protocol_version`].
    ///
    /// When unset, the SDK starts at the per-network [`min_protocol_version`] and
    /// ratchets upward via auto-detection.
    pub fn with_version(mut self, version: &'static PlatformVersion) -> Self {
        self.version = Some(version);
        self.version_pinned = true;
        self
    }

    /// Override the initial protocol version seed while keeping auto-detect on.
    ///
    /// Unpinned SDKs otherwise seed at the per-network [`min_protocol_version`] and
    /// ratchet upward via `fetch_max` in `maybe_update_protocol_version` once the
    /// network's version is observed. This replaces that seed with `version`.
    ///
    /// The seed is used verbatim — including versions *below* the per-network floor
    /// (no construction-time clamp; configuring a valid seed is the caller's
    /// responsibility). A sub-floor seed is only corrected once a proven response
    /// ratchets the version upward; callers needing eager on-init discovery should
    /// call [`Sdk::refresh_protocol_version`] after building.
    ///
    /// Seeds `self.version` and keeps `version_pinned` `false`, so auto-detect stays
    /// on. Builder chains are last-write-wins: a later `with_initial_version` re-enables
    /// auto-detect that an earlier `with_version` disabled.
    pub fn with_initial_version(mut self, version: &'static PlatformVersion) -> Self {
        self.version = Some(version);
        self.version_pinned = false;
        self
    }

    /// Observe upward protocol-version ratchets.
    ///
    /// Auto-detect learns the network's protocol version from verified response
    /// metadata and keeps it in the SDK instance only. A host that wants the next
    /// instance to start where this one ended (so its first proved request already
    /// uses the right version) persists the value from here and seeds it back with
    /// [`SdkBuilder::with_initial_version`]. Called after the stored version has
    /// moved, once per upward step, with the new version; never for equal, lower,
    /// zero or unknown versions, and never on a pinned SDK.
    pub fn with_protocol_version_observer(mut self, observer: ProtocolVersionObserver) -> Self {
        self.protocol_version_observer = Some(observer);
        self
    }

    /// Configure context provider to use.
    ///
    /// Context provider is used to retrieve data contracts and quorum public keys from application state.
    /// It should be implemented by the user of this SDK to provide stateful information about the application.
    ///
    /// See [ContextProvider] for more information and [GrpcContextProvider] for an example implementation.
    pub fn with_context_provider<C: ContextProvider + 'static>(
        mut self,
        context_provider: C,
    ) -> Self {
        self.context_provider = Some(Arc::new(context_provider));

        self
    }

    /// Configure an already-shared context provider without adding another
    /// allocation around it.
    pub fn with_context_provider_arc(mut self, context_provider: Arc<dyn ContextProvider>) -> Self {
        self.context_provider = Some(context_provider);
        self
    }

    /// Set cancellation token that will be used by the Sdk.
    ///
    /// Once that cancellation token is cancelled, all pending requests shall terminate.
    pub fn with_cancellation_token(mut self, cancel_token: CancellationToken) -> Self {
        self.cancel_token = cancel_token;
        self
    }

    /// Use Dash Core as a wallet and context provider.
    ///
    /// This is a convenience method that configures the SDK to use Dash Core as a wallet and context provider.
    ///
    /// For more control over the configuration, use [`SdkBuilder::with_context_provider()`].
    ///
    /// This is temporary implementation, intended for development purposes.
    pub fn with_core(mut self, ip: &str, port: u16, user: &str, password: &str) -> Self {
        self.core_ip = ip.to_string();
        self.core_port = port;
        self.core_user = user.to_string();
        self.core_password = Zeroizing::from(password.to_string());

        self
    }

    /// Change number of blocks difference allowed between the last height and the height received in current response.
    ///
    /// If height received in response metadata is behind previously seen height by more than this value, the node
    /// is considered stale, and the request will fail.
    ///
    /// If None, the height is not checked.
    ///
    /// Note that this feature doesn't guarantee that you are getting latest data, but it significantly decreases
    /// probability of getting old data.
    ///
    /// This is set to `1` by default.
    pub fn with_height_tolerance(mut self, tolerance: Option<u64>) -> Self {
        self.metadata_height_tolerance = tolerance;
        self
    }

    /// How many milliseconds difference is allowed between the time received in response and current local time.
    /// If the received time differs from local time by more than this value, the remote node is stale.
    ///
    /// If None, the time is not checked.
    ///
    /// Network builders default to 31 minutes. Mock builders default to
    /// `None`. Disabling this for a proof-enabled network SDK requires a
    /// trusted initial height with height checking enabled.
    ///
    /// Note that enabling this check can cause issues if the local time is not synchronized with the network time,
    /// when the network is stalled or time between blocks increases significantly.
    ///
    /// Selecting a safe value for this parameter depends on maximum time between blocks mined on the network.
    /// For example, if the network is configured to mine a block every maximum 3 minutes, setting this value
    /// to a bit more than 6 minutes (to account for misbehaving proposers, network delays and local time
    /// synchronization issues) should be safe.
    pub fn with_time_tolerance(mut self, tolerance_ms: Option<u64>) -> Self {
        self.metadata_time_tolerance_ms = tolerance_ms;
        self
    }

    /// Seed proof freshness with an independently trusted Platform height.
    ///
    /// This can be used instead of the local-clock policy. The checkpoint must
    /// come from a trusted source and should be persisted with its network and
    /// provenance by the caller.
    pub fn with_trusted_initial_height(mut self, height: u64) -> Self {
        self.trusted_initial_height = Some(height);
        self
    }

    /// Configure directory where dumps of all requests and responses will be saved.
    /// Useful for debugging.
    ///
    /// This function will create the directory if it does not exist and save dumps of
    /// * all requests and responses - in files named `msg-*.json`
    /// * retrieved quorum public keys - in files named `quorum_pubkey-*.json`
    /// * retrieved data contracts - in files named `data_contract-*.json`
    ///
    /// These files can be used together with [MockDashPlatformSdk] to replay the requests and responses.
    /// See [MockDashPlatformSdk::load_expectations_sync()] for more information.
    ///
    /// Available only when `mocks` feature is enabled.
    #[cfg(feature = "mocks")]
    pub fn with_dump_dir(mut self, dump_dir: &Path) -> Self {
        self.dump_dir = Some(dump_dir.to_path_buf());
        self
    }

    /// Build the Sdk instance.
    ///
    /// This method will create the Sdk instance based on the configuration provided to the builder.
    ///
    /// # Errors
    ///
    /// This method will return an error if the Sdk cannot be created.
    pub fn build(self) -> Result<Sdk, Error> {
        if let Some(context_provider) = &self.context_provider {
            check_context_provider(context_provider.as_ref(), self.network, self.proofs)?;
        }
        let is_network_sdk = self.addresses.is_some();
        let has_height_anchor = self
            .trusted_initial_height
            .zip(self.metadata_height_tolerance)
            .is_some_and(|(height, tolerance)| height > tolerance);
        if is_network_sdk
            && self.proofs
            && self.metadata_time_tolerance_ms.is_none()
            && !has_height_anchor
        {
            return Err(Error::Config(
                "proof mode requires a trusted initial height or signed-time freshness policy"
                    .to_string(),
            ));
        }

        let dapi_client_settings = match self.settings {
            Some(settings) => DEFAULT_REQUEST_SETTINGS.override_by(settings),
            None => DEFAULT_REQUEST_SETTINGS,
        };

        let initial_version = self.version.unwrap_or_else(|| {
            PlatformVersion::get(min_protocol_version(self.network))
                .expect("min_protocol_version for a network must be a valid version")
        });

        let sdk= match self.addresses {
            // non-mock mode
            Some(addresses) => {
                #[allow(unused_mut)] // needs to be mutable for features other than wasm
                let mut dapi = DapiClient::new(addresses, dapi_client_settings);
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(pem) = self.ca_certificate {
                    dapi = dapi.with_ca_certificate(pem);
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(proxy) = self.proxy {
                    dapi = dapi.with_proxy(proxy);
                }

                #[cfg(feature = "mocks")]
                let dapi = dapi.dump_dir(self.dump_dir.clone());

                #[cfg(feature = "mocks")]
                let mut generated_grpc_provider = None;
                let context_provider = match self.context_provider {
                    Some(provider) => provider,
                    None => {
                        #[cfg(feature = "mocks")]
                        if !self.core_ip.is_empty() {
                            tracing::warn!(
                                "ContextProvider not set, falling back to a mock one; use SdkBuilder::with_context_provider() to set it up");
                            let mut provider = GrpcContextProvider::new(None,
                                &self.core_ip, self.core_port, &self.core_user, &self.core_password,
                                self.data_contract_cache_size, self.token_config_cache_size, self.quorum_public_keys_cache_size)?;
                            if self.dump_dir.is_some() {
                                provider.set_dump_dir(self.dump_dir.clone());
                            }
                            let provider = Arc::new(provider);
                            generated_grpc_provider = Some(Arc::clone(&provider));
                            provider as Arc<dyn ContextProvider>
                        } else {
                            return Err(Error::Config(concat!(
                                "context provider is not set, configure it with SdkBuilder::with_context_provider() ",
                                "or configure Core access with SdkBuilder::with_core() to use mock context provider")
                                .to_string()));
                        }
                        #[cfg(not(feature = "mocks"))]
                        return Err(Error::Config(concat!(
                            "context provider is not set, configure it with SdkBuilder::with_context_provider() ",
                            "or enable `mocks` feature to use mock context provider")
                            .to_string()));
                    }
                };

                let sdk= Sdk{
                    network: self.network,
                    dapi_client_settings,
                    inner:SdkInstance::Dapi { dapi },
                    proofs:self.proofs,
                    context_provider: Arc::new(ArcSwap::from_pointee(context_provider)),
                    cancel_token: self.cancel_token,
                    nonce_cache: Default::default(),
                    own_submissions: Arc::default(),
                    last_switches_read: Arc::default(),
                    // Seed atomic with the initial version; whether the version is
                    // pinned is controlled separately by `version_pinned`.
                    protocol_version: Arc::new(atomic::AtomicU32::new(initial_version.protocol_version)),
                    version_pinned: self.version_pinned,
                    verified_protocol_version: Arc::new(atomic::AtomicU32::new(0)),
                    verified_block_time_ms: Arc::default(),
                    probe_hold: Arc::default(),
                    inside_version_probe: false,
                    protocol_version_observer: self.protocol_version_observer.clone(),
                    #[cfg(feature = "mocks")]
                    enforce_protocol_gate_on_mock: false,
                    metadata_last_seen_height: Arc::new(atomic::AtomicU64::new(
                        self.trusted_initial_height.unwrap_or(0),
                    )),
                    metadata_height_tolerance: self.metadata_height_tolerance,
                    metadata_time_tolerance_ms: self.metadata_time_tolerance_ms,
                    #[cfg(feature = "mocks")]
                    dump_dir: self.dump_dir,
                };
                #[cfg(feature = "mocks")]
                if let Some(provider) = generated_grpc_provider {
                    provider.set_sdk(Some(sdk.clone()));
                }

                sdk
            },
            #[cfg(feature = "mocks")]
            // mock mode
            None => {
                let dapi =Arc::new(Mutex::new(  MockDapiClient::new()));
                // We create mock context provider that will use the mock DAPI client to retrieve data contracts.
                let  context_provider = self.context_provider.unwrap_or_else(||{
                    let mut cp=MockContextProvider::new();
                    if let Some(ref dump_dir) = self.dump_dir {
                        cp.quorum_keys_dir(Some(dump_dir.clone()));
                    }
                    Arc::new(cp)
                }
                );
                let mock_sdk = MockDashPlatformSdk::new(Arc::clone(&dapi));
                let mock_sdk = Arc::new(Mutex::new(mock_sdk));
                let sdk= Sdk {
                    network: self.network,
                    dapi_client_settings,
                    inner:SdkInstance::Mock {
                        mock:mock_sdk.clone(),
                        dapi,
                        address_list: AddressList::new(),
                    },
                    dump_dir: self.dump_dir.clone(),
                    proofs:self.proofs,
                    nonce_cache: Default::default(),
                    own_submissions: Arc::default(),
                    last_switches_read: Arc::default(),
                    protocol_version: Arc::new(atomic::AtomicU32::new(initial_version.protocol_version)),
                    version_pinned: self.version_pinned,
                    verified_protocol_version: Arc::new(atomic::AtomicU32::new(0)),
                    verified_block_time_ms: Arc::default(),
                    probe_hold: Arc::default(),
                    inside_version_probe: false,
                    protocol_version_observer: self.protocol_version_observer.clone(),
                    #[cfg(feature = "mocks")]
                    enforce_protocol_gate_on_mock: false,
                    context_provider: Arc::new(ArcSwap::from_pointee(context_provider)),
                    cancel_token: self.cancel_token,
                    metadata_last_seen_height: Arc::new(atomic::AtomicU64::new(
                        self.trusted_initial_height.unwrap_or(0),
                    )),
                    metadata_height_tolerance: self.metadata_height_tolerance,
                    metadata_time_tolerance_ms: self.metadata_time_tolerance_ms,
                };
                let mut guard = mock_sdk.try_lock().expect("mock sdk is in use by another thread and cannot be reconfigured");
                guard.set_sdk(sdk.clone());
                if let Some(ref dump_dir) = self.dump_dir {
                    guard.load_expectations_sync(dump_dir)?;
                };

                sdk
            },
            #[cfg(not(feature = "mocks"))]
            None => return Err(Error::Config("Mock mode is not available. Please enable `mocks` feature or provide address list.".to_string())),
        };

        Ok(sdk)
    }
}

/// Refuse a context provider whose requirements an SDK on `network`, with
/// proofs on or off, cannot meet.
fn check_context_provider(
    context_provider: &dyn ContextProvider,
    network: Network,
    proofs: bool,
) -> Result<(), Error> {
    if let Some(provider_network) = context_provider.network() {
        if provider_network != network {
            return Err(Error::Config(format!(
                "the context provider serves {provider_network:?} quorums, but the SDK targets {network:?}"
            )));
        }
    }
    if !proofs && context_provider.requires_proofs() {
        return Err(Error::Config(
            "the context provider requires proofs, but they are turned off with with_proofs(false)"
                .to_string(),
        ));
    }
    Ok(())
}

pub fn prettify_proof(proof: &Proof) -> String {
    let config = PLATFORM_BINCODE_CONFIG;
    let grovedb_proof: Result<GroveDBProof, DecodeError> =
        bincode::decode_from_slice_untrusted(&proof.grovedb_proof, config).map(|(a, _)| a);

    let grovedb_proof_string = match grovedb_proof {
        Ok(proof) => format!("{}", proof),
        Err(_) => "Invalid GroveDBProof".to_string(),
    };
    format!(
        "Proof {{
            grovedb_proof: {},
            quorum_hash: 0x{},
            signature: 0x{},
            round: {},
            block_id_hash: 0x{},
            quorum_type: {},
        }}",
        grovedb_proof_string,
        hex::encode(&proof.quorum_hash),
        hex::encode(&proof.signature),
        proof.round,
        hex::encode(&proof.block_id_hash),
        proof.quorum_type,
    )
}

#[cfg(test)]
pub(crate) mod test {
    use std::future::ready;
    use std::sync::Arc;

    use crate::sync::retry;
    use dapi_grpc::platform::v0::{GetIdentityRequest, ResponseMetadata};
    use rs_dapi_client::transport::TransportRequest;
    use rs_dapi_client::{AddressList, ExecutionError, ExecutionResponse, RequestSettings};
    use test_case::test_matrix;

    use crate::SdkBuilder;

    /// A scoped SDK selects only its one address, and leaves the SDK it was
    /// made from with its own list.
    #[test]
    fn should_scope_requests_to_one_address_without_changing_the_shared_list() {
        let shared: AddressList = "http://127.0.0.1:3000,http://127.0.0.1:3001"
            .parse()
            .expect("addresses");
        let sdk = SdkBuilder::new(shared.clone())
            .with_core("127.0.0.1", 1, "user", "password")
            .build()
            .expect("an sdk");
        let address: rs_dapi_client::Address = "http://127.0.0.1:3001".parse().expect("address");

        let scoped = sdk.scoped_to_address(address.clone());

        assert_eq!(scoped.address_list().get_live_addresses(), vec![address]);
        assert_eq!(sdk.address_list().len(), 2);
        assert_eq!(shared.len(), 2);
    }

    use super::{min_protocol_version, Network};
    use dash_context_provider::{ContextProvider, ContextProviderError};
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
    use dpp::version::PlatformVersion;

    #[test_matrix(["get_addresses_infos", "get_address_info"], [Some(1), Some(20)])]
    #[tokio::test]
    async fn should_retry_one_block_stale_address_nonce_read_on_fresh_node(
        method: &str,
        tolerance: Option<u64>,
    ) {
        let sdk = SdkBuilder::new_mock()
            .with_height_tolerance(tolerance)
            .with_trusted_initial_height(100)
            .build()
            .unwrap();
        let addresses: AddressList = "http://127.0.0.1:3001,http://127.0.0.1:3002"
            .parse()
            .unwrap();
        let nodes = addresses.get_live_addresses();
        let lagging = &nodes[0];
        let fresh = &nodes[1];
        let mut sends = 0;
        // Proof verification is mocked; use the same metadata validation and retry
        // machinery as Fetch/FetchMany after verifying each response's proof.
        let response = retry(
            &addresses,
            RequestSettings {
                retries: Some(1),
                ban_failed_address: Some(true),
                ..Default::default()
            },
            |_| {
                sends += 1;
                let (node, height, nonce) = if sends == 1 {
                    (lagging, 99, 0)
                } else {
                    assert_eq!(addresses.get_live_address(), Some(fresh.clone()));
                    (fresh, 100, 1)
                };
                ready(
                    sdk.verify_response_metadata(
                        method,
                        &ResponseMetadata {
                            height,
                            ..Default::default()
                        },
                    )
                    .map(|()| ExecutionResponse {
                        inner: nonce,
                        retries: 0,
                        address: node.clone(),
                    })
                    .map_err(|inner| ExecutionError {
                        possibly_accepted: false,
                        inner,
                        retries: 0,
                        address: Some(node.clone()),
                    }),
                )
            },
        )
        .await
        .unwrap();
        assert_eq!(sends, 2);
        assert_eq!(response.inner, 1);
        assert_eq!(response.address, *fresh);
        assert!(addresses.is_banned(lagging));
    }

    #[test_matrix(["get_addresses_infos", "get_address_info", "get_identity"])]
    fn should_preserve_disabled_height_checks_for_address_info(method: &str) {
        let sdk = SdkBuilder::new_mock()
            .with_height_tolerance(None)
            .with_trusted_initial_height(100)
            .build()
            .unwrap();
        sdk.verify_response_metadata(
            method,
            &ResponseMetadata {
                height: 99,
                ..Default::default()
            },
        )
        .expect("height checks remain disabled");
    }

    /// Mainnet Evo masternodes expose the Platform HTTP endpoint on 443.
    const MAINNET_PLATFORM_HTTP_PORT: u16 = 443;
    /// Testnet Evo masternodes expose the Platform HTTP endpoint on 1443.
    const TESTNET_PLATFORM_HTTP_PORT: u16 = 1443;

    #[cfg(all(feature = "mocks", not(target_arch = "wasm32")))]
    #[test]
    fn with_proxy_reaches_the_dapi_client() {
        use rs_dapi_client::transport::{ProxyEndpoint, Socks5Auth, Socks5Proxy};

        let proxy = Socks5Proxy {
            endpoint: ProxyEndpoint::Tcp("127.0.0.1:9050".parse().expect("address")),
            auth: Socks5Auth::RandomPerConnection,
        };
        let sdk = SdkBuilder::new("https://127.0.0.1:1443".parse().expect("address list"))
            .with_context_provider(dash_context_provider::MockContextProvider::new())
            .with_proxy(proxy.clone())
            .build()
            .expect("sdk");

        match &sdk.inner {
            super::SdkInstance::Dapi { dapi } => assert_eq!(dapi.proxy, Some(proxy)),
            super::SdkInstance::Mock { .. } => panic!("expected a network SDK"),
        }
    }

    /// A request that lacks its version is refused before a node is asked on the fetch paths
    /// too: handing `fetch_many` a default-constructed request ends in INVALID_ARGUMENT, and
    /// no node is banned for it.
    #[cfg(all(feature = "mocks", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn should_refuse_a_fetch_of_a_request_without_a_version_before_asking_a_node() {
        use crate::platform::FetchMany;
        use dapi_grpc::platform::v0::GetDataContractsRequest;
        use dapi_grpc::tonic::Code;
        use rs_dapi_client::transport::TransportError;
        use rs_dapi_client::DapiClientError;

        let sdk = SdkBuilder::new(
            "https://127.0.0.1:1443,https://127.0.0.1:1444"
                .parse()
                .expect("address list"),
        )
        .with_context_provider(dash_context_provider::MockContextProvider::new())
        .build()
        .expect("sdk");

        let error = DataContract::fetch_many(&sdk, GetDataContractsRequest::default())
            .await
            .expect_err("a request without a version is refused");

        assert!(
            matches!(
                &error,
                crate::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                    status
                ))) if status.code() == Code::InvalidArgument
                    && status.message() == "missing request version"
            ),
            "{error:?}"
        );
        let addresses = sdk.address_list();
        assert_eq!(addresses.get_live_addresses().len(), 2);
        assert!(addresses.ban_info().iter().all(|info| !info.banned));

        // A request only nodes from protocol version 14 serve: without its version it
        // declares no protocol requirement, so the SDK does not first ask the network
        // which version it runs. Asking these addresses would fail and ban them.
        use crate::platform::identity_keys_remaining_budgets::IdentityKeysRemainingBudgets;
        use crate::platform::{Fetch, ProtocolRequirement};
        use dapi_grpc::platform::v0::GetIdentityKeysRemainingBudgetsRequest;

        let gated = GetIdentityKeysRemainingBudgetsRequest::default();
        assert_eq!(gated.needs_protocol_version(), Some(14));
        assert_eq!(ProtocolRequirement::of_request(&gated), None);
        let error = IdentityKeysRemainingBudgets::fetch(&sdk, gated)
            .await
            .expect_err("a request without a version is refused");
        assert!(
            matches!(
                &error,
                crate::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                    status
                ))) if status.code() == Code::InvalidArgument
                    && status.message() == "missing request version"
            ),
            "{error:?}"
        );
        assert_eq!(addresses.get_live_addresses().len(), 2);
        assert!(addresses.ban_info().iter().all(|info| !info.banned));
    }

    #[test]
    fn new_testnet_sources_bootstrap_from_seeds() {
        let builder = SdkBuilder::new_testnet();
        let address_list = builder
            .addresses
            .as_ref()
            .expect("testnet builder should configure default addresses");

        assert_eq!(builder.network, Network::Testnet);
        assert!(
            !address_list.is_empty(),
            "testnet must have at least one bootstrap address"
        );
        for address in address_list.get_live_addresses() {
            assert_eq!(
                address.uri().port_u16(),
                Some(TESTNET_PLATFORM_HTTP_PORT),
                "testnet bootstrap address must use the platform HTTP port",
            );
        }
    }

    #[test]
    fn new_mainnet_sources_bootstrap_from_seeds() {
        let builder = SdkBuilder::new_mainnet();
        let address_list = builder
            .addresses
            .as_ref()
            .expect("mainnet builder should configure default addresses");

        assert_eq!(builder.network, Network::Mainnet);
        assert!(
            !address_list.is_empty(),
            "mainnet must have at least one bootstrap address"
        );
        for address in address_list.get_live_addresses() {
            assert_eq!(
                address.uri().port_u16(),
                Some(MAINNET_PLATFORM_HTTP_PORT),
                "mainnet bootstrap address must use the platform HTTP port",
            );
        }
    }

    mod seed_tls_filter {
        use super::super::{address_list_from_seeds, seed_tls_deterministically_bad};
        use dash_network_seeds::{
            CoreStatus, MasternodeSeed, MasternodeType, PlatformStatus, Reachability, SslStatus,
        };

        /// `host` disambiguates seeds — [`AddressList`] dedupes by URI, so
        /// every test seed needs a distinct IP.
        fn seed(host: u8, platform: Option<PlatformStatus>) -> MasternodeSeed {
            MasternodeSeed {
                address: format!("203.0.113.{host}:9999").parse().unwrap(),
                mn_type: MasternodeType::Evo,
                platform_http_port: Some(443),
                core: CoreStatus::default(),
                platform,
            }
        }

        fn status(ssl: SslStatus, reachable: Reachability) -> PlatformStatus {
            PlatformStatus {
                reachable,
                ssl,
                ..PlatformStatus::default()
            }
        }

        /// Every `SslStatus` × probe-reachability combination, against the
        /// contract: cert-level verdicts (`Expired`/`SelfSigned`/`Untrusted`)
        /// are deterministic regardless of reachability; `NoHandshake` is
        /// deterministic only when the probe's TCP connect succeeded;
        /// `Valid`/`Unknown`/unprobed are never rejected.
        #[test]
        fn classification_covers_every_status_combination() {
            let reachabilities = [
                Reachability::Unknown,
                Reachability::Ok,
                Reachability::Timeout,
                Reachability::Refused,
                Reachability::Error,
            ];
            for reachable in reachabilities {
                for ssl in [
                    SslStatus::Expired,
                    SslStatus::SelfSigned,
                    SslStatus::Untrusted,
                ] {
                    assert!(
                        seed_tls_deterministically_bad(Some(&status(ssl, reachable))),
                        "{ssl:?} must be rejected regardless of {reachable:?}"
                    );
                }
                for ssl in [SslStatus::Valid, SslStatus::Unknown] {
                    assert!(
                        !seed_tls_deterministically_bad(Some(&status(ssl, reachable))),
                        "{ssl:?} must never be rejected ({reachable:?})"
                    );
                }
                assert_eq!(
                    seed_tls_deterministically_bad(Some(&status(
                        SslStatus::NoHandshake,
                        reachable
                    ))),
                    reachable == Reachability::Ok,
                    "NoHandshake must be rejected only when TCP connect succeeded ({reachable:?})"
                );
            }
            assert!(
                !seed_tls_deterministically_bad(None),
                "an unprobed seed must never be rejected"
            );
        }

        #[test]
        fn filter_drops_only_deterministic_failures() {
            let seeds = vec![
                seed(1, Some(status(SslStatus::Valid, Reachability::Ok))),
                seed(2, Some(status(SslStatus::Expired, Reachability::Ok))),
                seed(
                    3,
                    Some(status(SslStatus::NoHandshake, Reachability::Timeout)),
                ),
                seed(4, Some(status(SslStatus::NoHandshake, Reachability::Ok))),
                seed(5, None),
            ];
            assert_eq!(address_list_from_seeds(&seeds, true).len(), 3);
            assert_eq!(address_list_from_seeds(&seeds, false).len(), 5);
        }

        /// The all-rejected input exercises the empty-filter result the
        /// caller falls back from; the fallback itself must retain the
        /// full set.
        #[test]
        fn all_rejected_input_yields_empty_filtered_and_full_unfiltered() {
            let seeds = vec![
                seed(1, Some(status(SslStatus::Expired, Reachability::Ok))),
                seed(2, Some(status(SslStatus::Untrusted, Reachability::Timeout))),
            ];
            assert!(address_list_from_seeds(&seeds, true).is_empty());
            assert_eq!(address_list_from_seeds(&seeds, false).len(), 2);
        }

        #[test]
        fn seed_without_platform_port_is_always_skipped() {
            let mut no_port = seed(1, Some(status(SslStatus::Valid, Reachability::Ok)));
            no_port.platform_http_port = None;
            assert!(address_list_from_seeds(&[no_port], false).is_empty());
        }
    }

    /// Smoke signal: the upstream seed lists are far larger than 10 entries on
    /// both networks. If parsing drops most of them we want a loud test
    /// failure rather than silently shipping a near-empty bootstrap list.
    #[test]
    fn bootstrap_counts_reasonable() {
        let mainnet = SdkBuilder::new_mainnet()
            .addresses
            .expect("mainnet builder should configure default addresses");
        let testnet = SdkBuilder::new_testnet()
            .addresses
            .expect("testnet builder should configure default addresses");
        assert!(
            mainnet.len() >= 10,
            "expected >=10 mainnet bootstrap addresses, got {}",
            mainnet.len()
        );
        assert!(
            testnet.len() >= 10,
            "expected >=10 testnet bootstrap addresses, got {}",
            testnet.len()
        );
    }

    #[test]
    fn network_builders_enable_an_independent_time_anchor() {
        assert_eq!(
            SdkBuilder::new_testnet().metadata_time_tolerance_ms,
            Some(super::DEFAULT_METADATA_TIME_TOLERANCE_MS)
        );
        assert_eq!(SdkBuilder::new_mock().metadata_time_tolerance_ms, None);
    }

    #[test]
    fn proof_enabled_network_builder_rejects_missing_freshness_anchor() {
        let error = SdkBuilder::new(super::AddressList::new())
            .with_time_tolerance(None)
            .build()
            .expect_err("network proof mode must have an independent freshness anchor");

        assert!(
            matches!(error, crate::Error::Config(message) if message.contains("trusted initial height"))
        );
    }

    #[test_matrix(0, 0; "zero height")]
    #[test_matrix(1, 1; "height equals tolerance")]
    #[test_matrix(1, 2; "height below tolerance")]
    fn proof_enabled_network_builder_rejects_ineffective_height_anchor(
        trusted_height: u64,
        tolerance: u64,
    ) {
        let error = SdkBuilder::new(super::AddressList::new())
            .with_time_tolerance(None)
            .with_height_tolerance(Some(tolerance))
            .with_trusted_initial_height(trusted_height)
            .build()
            .expect_err("trusted height must impose a freshness floor");

        assert!(
            matches!(error, crate::Error::Config(message) if message.contains("trusted initial height"))
        );
    }

    /// A provider that states requirements and serves nothing.
    struct Requiring {
        network: Option<Network>,
        proofs: bool,
    }

    impl ContextProvider for Requiring {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Config("serves nothing".to_string()))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }

        fn network(&self) -> Option<Network> {
            self.network
        }

        fn requires_proofs(&self) -> bool {
            self.proofs
        }
    }

    fn is_config_error(error: crate::Error, needle: &str) -> bool {
        matches!(error, crate::Error::Config(message) if message.contains(needle))
    }

    /// A provider that requires proofs is refused with proofs turned off,
    /// whichever of the two the caller configured first, and by
    /// `set_context_provider` on an SDK built without proofs.
    #[test]
    fn should_refuse_a_provider_that_requires_proofs_with_proofs_off() {
        let requiring = || Requiring {
            network: Some(Network::Testnet),
            proofs: true,
        };
        let before = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_proofs(false)
            .with_context_provider(requiring());
        let after = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_context_provider(requiring())
            .with_proofs(false);
        for builder in [before, after] {
            let error = builder.build().expect_err("refused");
            assert!(is_config_error(error, "requires proofs"));
        }

        let unproved = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_proofs(false)
            .with_context_provider(Requiring {
                network: Some(Network::Testnet),
                proofs: false,
            })
            .build()
            .expect("an SDK without proofs");
        let error = unproved
            .set_context_provider(requiring())
            .expect_err("refused");
        assert!(is_config_error(error, "requires proofs"));
        assert!(
            !unproved.context_provider().expect("kept").requires_proofs(),
            "the refused provider replaced the one the SDK had"
        );

        SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_proofs(false)
            .with_proofs(true)
            .with_context_provider(requiring())
            .build()
            .expect("proofs turned back on");
        SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_proofs(false)
            .with_context_provider(Requiring {
                network: None,
                proofs: false,
            })
            .build()
            .expect("a provider that does not require proofs");
    }

    /// A provider that serves one network is refused by an SDK for another,
    /// in the builder and in `set_context_provider`, which keeps the provider
    /// it had.
    #[test]
    fn should_refuse_a_provider_for_another_network() {
        let mainnet = || Requiring {
            network: Some(Network::Mainnet),
            proofs: false,
        };
        let error = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_context_provider(mainnet())
            .build()
            .expect_err("refused");
        assert!(is_config_error(error, "Mainnet"));

        let sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_context_provider(Requiring {
                network: Some(Network::Testnet),
                proofs: false,
            })
            .build()
            .expect("the same network is accepted");
        let error = sdk.set_context_provider(mainnet()).expect_err("refused");
        assert!(is_config_error(error, "Mainnet"));
        assert_eq!(
            sdk.context_provider().expect("kept").network(),
            Some(Network::Testnet)
        );
        sdk.set_context_provider(Requiring {
            network: None,
            proofs: false,
        })
        .expect("a provider that names no network");
    }

    /// A provider handed to the builder as an `Arc` is checked like any other.
    #[test]
    fn should_check_a_provider_given_as_an_arc_like_any_other() {
        for (provider, needle) in [
            (
                Requiring {
                    network: Some(Network::Mainnet),
                    proofs: false,
                },
                "Mainnet",
            ),
            (
                Requiring {
                    network: Some(Network::Testnet),
                    proofs: true,
                },
                "requires proofs",
            ),
        ] {
            let error = SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .with_proofs(false)
                .with_context_provider_arc(Arc::new(provider))
                .build()
                .expect_err("refused");
            assert!(is_config_error(error, needle));
        }
    }

    /// Every clone of an SDK reads the provider set last on any of them,
    /// whether it was cloned before or after: a wallet manager holding a
    /// clone follows the provider the application installs later.
    #[test]
    fn should_share_a_provider_set_on_one_clone_with_every_clone() {
        let naming = |network| Requiring {
            network,
            proofs: false,
        };
        let network_of = |sdk: &super::Sdk| sdk.context_provider().expect("installed").network();
        let sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_context_provider(naming(Some(Network::Testnet)))
            .build()
            .expect("a mock SDK");
        let earlier = sdk.clone();
        let held = sdk.context_provider().expect("installed");

        earlier
            .set_context_provider(naming(None))
            .expect("a provider that names no network");
        assert_eq!(
            held.network(),
            Some(Network::Testnet),
            "a provider taken before the change is still the one taken"
        );
        let later = sdk.clone();
        for (clone, which) in [(&sdk, "original"), (&earlier, "setter"), (&later, "later")] {
            assert_eq!(
                network_of(clone),
                None,
                "the {which} SDK does not use the provider set last"
            );
        }

        sdk.set_context_provider(naming(Some(Network::Testnet)))
            .expect("a provider for the SDK's network");
        later
            .set_context_provider(naming(Some(Network::Mainnet)))
            .expect_err("a provider for another network");
        for (clone, which) in [(&sdk, "setter"), (&earlier, "earlier"), (&later, "later")] {
            assert_eq!(
                network_of(clone),
                Some(Network::Testnet),
                "the {which} SDK does not use the provider set last"
            );
        }
    }

    #[test]
    fn height_only_address_checkpoint_uses_trusted_height_floor() {
        let sdk = SdkBuilder::new_mock()
            .with_time_tolerance(None)
            .with_height_tolerance(Some(2))
            .with_trusted_initial_height(100)
            .build()
            .expect("effective trusted height should permit height-only proof mode");

        assert!(matches!(
            sdk.verify_response_metadata(
                "get_addresses_trunk_state",
                &ResponseMetadata {
                    height: 97,
                    ..Default::default()
                },
            ),
            Err(crate::Error::StaleNode(
                super::StaleNodeError::Height { .. }
            ))
        ));
        assert_eq!(
            sdk.metadata_last_seen_height
                .load(std::sync::atomic::Ordering::Acquire),
            100,
            "a rejected stale checkpoint must not lower the trusted floor"
        );
    }

    #[test]
    fn trusted_initial_height_seeds_the_high_water_mark() {
        let sdk = SdkBuilder::new_mock()
            .with_trusted_initial_height(42)
            .build()
            .expect("mock SDK should build");

        assert_eq!(
            sdk.metadata_last_seen_height
                .load(std::sync::atomic::Ordering::Acquire),
            42
        );
    }

    #[test_matrix(97..102, 100, 2, false; "valid height")]
    #[test_case(103, 100, 2, true; "invalid height")]
    fn test_verify_metadata_height(
        expected_height: u64,
        received_height: u64,
        tolerance: u64,
        expect_err: bool,
    ) {
        let metadata = ResponseMetadata {
            height: received_height,
            ..Default::default()
        };

        let last_seen_height = Arc::new(std::sync::atomic::AtomicU64::new(expected_height));

        let result = super::verify_metadata_height(
            &metadata,
            tolerance,
            Arc::clone(&last_seen_height),
            None,
        );

        assert_eq!(result.is_err(), expect_err);
        if result.is_ok() {
            assert_eq!(
                last_seen_height.load(std::sync::atomic::Ordering::Relaxed),
                expected_height.max(received_height),
                "height high-water mark must never decrease"
            );
        }
    }

    #[test]
    fn accepted_height_tolerance_cannot_walk_the_watermark_backwards() {
        let last_seen_height = Arc::new(std::sync::atomic::AtomicU64::new(100));

        super::verify_metadata_height(
            &ResponseMetadata {
                height: 99,
                ..Default::default()
            },
            1,
            Arc::clone(&last_seen_height),
            None,
        )
        .expect("one block behind is within tolerance");
        assert_eq!(
            last_seen_height.load(std::sync::atomic::Ordering::Acquire),
            100
        );

        super::verify_metadata_height(
            &ResponseMetadata {
                height: 98,
                ..Default::default()
            },
            1,
            Arc::clone(&last_seen_height),
            None,
        )
        .expect_err("a second rollback step must be compared with the high-water mark");
        assert_eq!(
            last_seen_height.load(std::sync::atomic::Ordering::Acquire),
            100
        );

        super::verify_metadata_height(
            &ResponseMetadata {
                height: 101,
                ..Default::default()
            },
            1,
            Arc::clone(&last_seen_height),
            None,
        )
        .expect("a newer height should advance the high-water mark");
        assert_eq!(
            last_seen_height.load(std::sync::atomic::Ordering::Acquire),
            101
        );
    }

    #[test]
    fn cloned_sdk_verify_metadata_height() {
        let sdk1 = SdkBuilder::new_mock()
            .build()
            .expect("mock Sdk should be created");

        // First message verified, height 1.
        let metadata = ResponseMetadata {
            height: 1,
            ..Default::default()
        };

        // use dummy request type to satisfy generic parameter
        let request = GetIdentityRequest::default();
        sdk1.verify_response_metadata(request.method_name(), &metadata)
            .expect("metadata should be valid");

        assert_eq!(
            sdk1.metadata_last_seen_height
                .load(std::sync::atomic::Ordering::Relaxed),
            metadata.height,
            "initial height"
        );

        // now, we clone sdk and do two requests.
        let sdk2 = sdk1.clone();
        let sdk3 = sdk1.clone();

        // Second message verified, height 2.
        let metadata = ResponseMetadata {
            height: 2,
            ..Default::default()
        };
        // use dummy request type to satisfy generic parameter
        let request = GetIdentityRequest::default();
        sdk2.verify_response_metadata(request.method_name(), &metadata)
            .expect("metadata should be valid");

        assert_eq!(
            sdk1.metadata_last_seen_height
                .load(std::sync::atomic::Ordering::Relaxed),
            metadata.height,
            "first sdk should see height from second sdk"
        );
        assert_eq!(
            sdk3.metadata_last_seen_height
                .load(std::sync::atomic::Ordering::Relaxed),
            metadata.height,
            "third sdk should see height from second sdk"
        );

        // Third message verified, height 3.
        let metadata = ResponseMetadata {
            height: 3,
            ..Default::default()
        };
        // use dummy request type to satisfy generic parameter
        let request = GetIdentityRequest::default();
        sdk3.verify_response_metadata(request.method_name(), &metadata)
            .expect("metadata should be valid");

        assert_eq!(
            sdk1.metadata_last_seen_height
                .load(std::sync::atomic::Ordering::Relaxed),
            metadata.height,
            "first sdk should see height from third sdk"
        );

        assert_eq!(
            sdk2.metadata_last_seen_height
                .load(std::sync::atomic::Ordering::Relaxed),
            metadata.height,
            "second sdk should see height from third sdk"
        );

        // Now, using sdk1 for height 1 again should fail, as we are already at 3, with default tolerance 1.
        let metadata = ResponseMetadata {
            height: 1,
            ..Default::default()
        };

        let request = GetIdentityRequest::default();
        sdk1.verify_response_metadata(request.method_name(), &metadata)
            .expect_err("metadata should be invalid");
    }

    /// Helper: build a mock SDK with auto-detect enabled and a specific starting version.
    /// Does NOT call `with_version()` (which would disable auto-detect).
    fn mock_sdk_with_auto_detect(starting_version: u32) -> super::Sdk {
        use std::sync::atomic::Ordering;

        let sdk = SdkBuilder::new_mock()
            .build()
            .expect("mock Sdk should be created");
        sdk.protocol_version
            .store(starting_version, Ordering::Relaxed);
        sdk
    }

    #[test]
    fn test_protocol_version_info_tracks_observation_without_changing_pinned_version() {
        let version = super::PlatformVersion::latest();
        let sdk = SdkBuilder::new_mock()
            .with_version(version)
            .build()
            .unwrap();
        let clone = sdk.clone();
        let initial = sdk.protocol_version_info();
        assert_eq!(initial.verified_version, None);
        assert!(!initial.newer_protocol_available);
        sdk.record_verified_protocol_version(version.protocol_version);
        assert!(!clone.protocol_version_info().newer_protocol_available);
        sdk.record_verified_protocol_version(version.protocol_version + 1);
        let info = clone.protocol_version_info();
        assert_eq!(info.verified_version, Some(version.protocol_version + 1));
        assert_eq!(info.effective_version, version.protocol_version);
        assert_eq!(info.maximum_supported_version, version.protocol_version);
        assert!(info.newer_protocol_available);
        sdk.record_verified_protocol_version(version.protocol_version);
        assert_eq!(sdk.protocol_version_info(), info);
    }

    #[test]
    fn should_say_from_the_verified_version_whether_a_price_of_0_is_free() {
        let latest = super::PlatformVersion::latest().protocol_version;
        let free = |verified_version, effective_version| {
            super::ProtocolVersionInfo {
                verified_version,
                effective_version,
                maximum_supported_version: latest,
                newer_protocol_available: false,
            }
            .zero_price_is_free()
        };

        assert_eq!(free(None, latest), None, "nothing verified yet");
        assert_eq!(free(Some(15), 15), Some(false));
        assert_eq!(free(Some(16), 16), Some(true));
        assert_eq!(free(Some(15), 16), Some(false), "the network decides");
        assert_eq!(free(Some(16), 15), Some(true), "the network decides");
        assert_eq!(free(Some(latest + 1), latest), Some(true), "a newer one");
        assert_eq!(free(Some(0), latest), None, "no version at all");
    }

    #[test]
    fn test_version_update_from_metadata() {
        let sdk = mock_sdk_with_auto_detect(1);

        assert_eq!(sdk.protocol_version_number(), 1);

        let metadata = ResponseMetadata {
            protocol_version: 2,
            height: 1,
            ..Default::default()
        };

        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");

        assert_eq!(sdk.protocol_version_number(), 2);
        assert_eq!(sdk.version().protocol_version, 2);
    }

    #[test]
    fn test_unknown_version_ignored() {
        use dpp::version::PlatformVersion;

        let sdk = mock_sdk_with_auto_detect(PlatformVersion::latest().protocol_version);
        let original_version = sdk.protocol_version_number();

        let metadata = ResponseMetadata {
            protocol_version: 999,
            height: 1,
            ..Default::default()
        };

        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");

        assert_eq!(sdk.protocol_version_number(), original_version);
        assert_eq!(sdk.version().protocol_version, original_version);
    }

    #[test]
    fn test_version_shared_between_clones() {
        let sdk = mock_sdk_with_auto_detect(1);

        let clone = sdk.clone();

        let metadata = ResponseMetadata {
            protocol_version: 2,
            height: 1,
            ..Default::default()
        };

        clone
            .verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");

        assert_eq!(
            sdk.protocol_version_number(),
            2,
            "original should see update from clone"
        );
    }

    #[test]
    fn test_version_downgrade_ignored() {
        let sdk = mock_sdk_with_auto_detect(2);

        assert_eq!(sdk.protocol_version_number(), 2);

        let metadata = ResponseMetadata {
            protocol_version: 1,
            height: 1,
            ..Default::default()
        };

        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");

        assert_eq!(sdk.protocol_version_number(), 2);
    }

    #[test]
    fn test_version_zero_ignored() {
        use dpp::version::PlatformVersion;

        let sdk = mock_sdk_with_auto_detect(PlatformVersion::latest().protocol_version);
        let original_version = sdk.protocol_version_number();

        let metadata = ResponseMetadata {
            protocol_version: 0,
            height: 1,
            ..Default::default()
        };

        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");

        assert_eq!(sdk.protocol_version_number(), original_version);
    }

    #[test]
    fn test_concurrent_updates_converge_to_highest() {
        use std::thread;

        let sdk = mock_sdk_with_auto_detect(1);

        assert_eq!(sdk.protocol_version_number(), 1);

        let mut handles = Vec::new();
        // Spawn threads that race to update to version 2 and version 3
        for version in [2u32, 3, 2, 3, 2, 3] {
            let sdk_clone = sdk.clone();
            handles.push(thread::spawn(move || {
                let metadata = ResponseMetadata {
                    protocol_version: version,
                    height: 1,
                    ..Default::default()
                };
                sdk_clone
                    .verify_response_metadata_as_of("test", &metadata, None)
                    .expect("metadata should be valid");
            }));
        }

        for h in handles {
            h.join().expect("thread should not panic");
        }

        // Highest known version (3) must win regardless of thread ordering
        assert_eq!(
            sdk.protocol_version_number(),
            3,
            "concurrent updates must converge to highest version"
        );
    }

    // TC-7 (global DPP version sync) removed — set_current() is no longer called
    // from the SDK. Version is stored per-instance, not in the process-wide global.

    #[test]
    fn test_explicit_version_disables_auto_detect() {
        use dpp::version::PlatformVersion;

        // Pin at the mainnet default version. The network reporting a newer
        // version must still be ignored, because the pin disables auto-detect.
        let pinned = PlatformVersion::get(min_protocol_version(Network::Mainnet))
            .expect("mainnet-floor PV exists");
        let sdk = SdkBuilder::new_mock()
            .with_version(pinned)
            .build()
            .expect("mock Sdk should be created");

        assert_eq!(sdk.protocol_version_number(), pinned.protocol_version);
        assert!(sdk.version_pinned);

        // Network reports version 15 (> pinned) — should be ignored because version is pinned
        let newer = dpp::version::v15::PROTOCOL_VERSION_15;
        assert!(
            newer > pinned.protocol_version,
            "reported version must exceed the pin"
        );
        let metadata = ResponseMetadata {
            protocol_version: newer,
            height: 1,
            ..Default::default()
        };

        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");

        assert_eq!(
            sdk.protocol_version_number(),
            pinned.protocol_version,
            "pinned version must not be auto-updated"
        );
    }

    #[test]
    fn test_with_initial_version_seeds_to_older_network_version() {
        use dpp::version::PlatformVersion;

        // Caller seeds the auto-detect atomic at the mainnet default version.
        // `version_pinned` stays false, so fetch_max can still ratchet upward
        // when the network later moves to a newer PV.
        let floor = min_protocol_version(Network::Mainnet);
        let initial = PlatformVersion::get(floor).expect("mainnet-floor PV exists");
        let sdk = SdkBuilder::new_mock()
            .with_initial_version(initial)
            .build()
            .expect("mock Sdk should be created");

        assert_eq!(
            sdk.protocol_version_number(),
            floor,
            "with_initial_version must seed the atomic without pinning"
        );
        assert_eq!(sdk.version().protocol_version, floor);
        assert!(
            !sdk.version_pinned,
            "with_initial_version must keep auto-detect enabled"
        );

        // Metadata at the floor is accepted (matches current seed, no ratchet needed).
        let metadata = ResponseMetadata {
            protocol_version: floor,
            height: 1,
            ..Default::default()
        };
        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");
        assert_eq!(sdk.protocol_version_number(), floor);

        // And a newer network version still ratchets upward.
        let newer = dpp::version::v15::PROTOCOL_VERSION_15;
        assert!(newer > floor, "ratchet target must exceed the floor");
        let metadata = ResponseMetadata {
            protocol_version: newer,
            height: 2,
            ..Default::default()
        };
        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");
        assert_eq!(sdk.protocol_version_number(), newer);
    }

    #[test]
    fn test_with_initial_version_after_with_version_restores_auto_detect() {
        use dpp::version::PlatformVersion;

        // Last-write-wins composability: a later `with_initial_version`
        // must re-enable auto-detect that an earlier `with_version`
        // disabled.
        //
        // `v_old` sits at the mainnet default version so the last-write-wins
        // effect stays observable.
        let v_latest = PlatformVersion::latest();
        let v_old = PlatformVersion::get(min_protocol_version(Network::Mainnet))
            .expect("mainnet-floor PV exists");
        assert!(
            v_old.protocol_version < v_latest.protocol_version,
            "v_old must be below latest so the later ratchet is observable"
        );

        let sdk = SdkBuilder::new_mock()
            .with_version(v_latest)
            .with_initial_version(v_old)
            .build()
            .expect("mock Sdk should be created");

        assert_eq!(
            sdk.protocol_version_number(),
            v_old.protocol_version,
            "with_initial_version must overwrite the prior with_version seed"
        );
        assert!(
            !sdk.version_pinned,
            "with_initial_version must restore auto-detect after with_version disabled it"
        );

        // Ratchet upward via metadata observation works because auto-detect is on.
        let metadata = ResponseMetadata {
            protocol_version: v_latest.protocol_version,
            height: 1,
            ..Default::default()
        };
        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");
        assert_eq!(sdk.protocol_version_number(), v_latest.protocol_version);
    }

    #[test]
    fn test_mock_version_follows_outer_sdk_atomic() {
        use dpp::version::PlatformVersion;

        // Build a mock SDK with auto-detect, seeded at the mainnet default
        // version. After a metadata-driven ratchet to a newer PV, both the outer
        // SDK's `version()` and the inner
        // `MockDashPlatformSdk::version()` must report the same value — single
        // source of truth.
        let v_old = PlatformVersion::get(min_protocol_version(Network::Mainnet))
            .expect("mainnet-floor PV exists");
        let v_new = PlatformVersion::latest();
        assert!(
            v_old.protocol_version < v_new.protocol_version,
            "v_old must be below latest so the ratchet is observable"
        );

        let mut sdk = SdkBuilder::new_mock()
            .with_initial_version(v_old)
            .build()
            .expect("mock Sdk should be created");

        assert_eq!(sdk.version().protocol_version, v_old.protocol_version);
        {
            let mock = sdk.mock();
            assert_eq!(
                mock.version().protocol_version,
                v_old.protocol_version,
                "mock version must mirror outer SDK before ratchet"
            );
        }

        let metadata = ResponseMetadata {
            protocol_version: v_new.protocol_version,
            height: 1,
            ..Default::default()
        };
        sdk.verify_response_metadata_as_of("test", &metadata, None)
            .expect("metadata should be valid");

        assert_eq!(sdk.version().protocol_version, v_new.protocol_version);
        let mock = sdk.mock();
        assert_eq!(
            mock.version().protocol_version,
            v_new.protocol_version,
            "mock version must follow outer ratchet"
        );
    }

    #[test]
    fn test_default_builder_seeds_initial_protocol_version_floor() {
        // A default (unpinned) builder uses the mainnet network, so it must seed
        // the SDK at the mainnet `min_protocol_version` floor, not at latest().
        let sdk = SdkBuilder::new_mock()
            .build()
            .expect("mock Sdk should be created");

        let expected = min_protocol_version(Network::Mainnet);
        assert_eq!(
            sdk.protocol_version_number(),
            expected,
            "unpinned mainnet SDK must boot at the mainnet floor, not latest()"
        );
        assert_eq!(sdk.version().protocol_version, expected);
        assert!(
            !sdk.version_pinned,
            "default SDK must keep auto-detect enabled"
        );
    }

    #[test]
    fn test_default_floor_ratchets_up_but_never_down() {
        let sdk = SdkBuilder::new_mock()
            .build()
            .expect("mock Sdk should be created");
        // Default (mainnet) boot floor.
        let floor = min_protocol_version(Network::Mainnet);
        assert_eq!(sdk.protocol_version_number(), floor);

        // Ratchet to a fixed known target (PV15), not `floor + N`: stays valid as the
        // floor advances, and `maybe_update_protocol_version` only accepts known versions.
        let target = dpp::version::v15::PROTOCOL_VERSION_15;
        assert!(
            target > floor,
            "ratchet test target must exceed the floor; bump it if the floor reaches v15"
        );
        sdk.maybe_update_protocol_version(target);
        assert_eq!(
            sdk.protocol_version_number(),
            target,
            "auto-detect must ratchet upward from the floor"
        );

        // Never down: an older network version is ignored.
        sdk.maybe_update_protocol_version(floor - 1);
        assert_eq!(
            sdk.protocol_version_number(),
            target,
            "ratchet must never downgrade below the highest observed version"
        );
    }

    /// Regression guard for the verify-before-ratchet security invariant.
    ///
    /// The full tampered-*signed*-proof path isn't unit-testable here: it needs a
    /// quorum BLS signature, a context provider, and a `FromProof` verifier round-trip.
    /// Both ratchet sites run the `FromProof` verifier (structural + `verify_tenderdash_proof`)
    /// BEFORE `accept_verified_metadata` → `maybe_update_protocol_version`: the query path via
    /// `parse_proof_with_metadata_and_proof`, the broadcast wait-path in `broadcast.rs` (see the
    /// guard comments at both call sites). Here we lock in the ratchet's own gates: it must NOT
    /// raise the stored version off untrustworthy inputs (unknown / zero / lower), so even a
    /// metadata value that slipped past verification can't move the SDK to a bogus version.
    #[test]
    fn test_ratchet_rejects_unknown_and_non_upward_versions() {
        let sdk = SdkBuilder::new_mock()
            .build()
            .expect("mock Sdk should be created");
        // Default (mainnet) boot floor.
        let floor = min_protocol_version(Network::Mainnet);
        assert_eq!(sdk.protocol_version_number(), floor);

        // Unknown (above LATEST_VERSION): rejected, version unchanged.
        sdk.maybe_update_protocol_version(dpp::version::LATEST_VERSION + 1);
        assert_eq!(
            sdk.protocol_version_number(),
            floor,
            "unknown protocol version must not move the stored version"
        );

        // Zero (e.g. metadata default / stripped field): ignored.
        sdk.maybe_update_protocol_version(0);
        assert_eq!(
            sdk.protocol_version_number(),
            floor,
            "zero protocol version must be ignored"
        );

        // Equal: no-op (no spurious downgrade or churn).
        sdk.maybe_update_protocol_version(floor);
        assert_eq!(sdk.protocol_version_number(), floor);

        // Lower known version: ignored by the upward-only guard.
        sdk.maybe_update_protocol_version(floor - 1);
        assert_eq!(
            sdk.protocol_version_number(),
            floor,
            "lower known version must not downgrade the stored version"
        );
    }

    /// A pin *below* the per-network [`min_protocol_version`] is preserved as-is
    /// (no construction-time clamp) and `version_pinned` stays `true`.
    #[test]
    fn test_explicit_pin_below_floor_is_preserved() {
        use dpp::version::PlatformVersion;

        let floor = min_protocol_version(Network::Mainnet);
        let below = floor - 1;
        let pinned = PlatformVersion::get(below).expect("sub-floor PV exists");
        let sdk = SdkBuilder::new_mock()
            .with_version(pinned)
            .build()
            .expect("mock Sdk should be created");

        assert_eq!(
            sdk.protocol_version_number(),
            below,
            "a pin below the floor must be preserved"
        );
        // Still pinned: auto-detect stays disabled.
        assert!(sdk.version_pinned);
    }

    // -----------------------------------------------------------------
    // per-network protocol-version floor + non-mainnet boot/refresh
    // -----------------------------------------------------------------

    /// An unpinned testnet SDK boots at the `min_protocol_version` floor, just
    /// like the mainnet default, and stays there until a proven response ratchets
    /// it upward.
    #[test]
    fn test_testnet_default_builder_boots_at_per_network_floor() {
        let sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock Sdk should be created");

        assert_eq!(
            sdk.protocol_version_number(),
            min_protocol_version(Network::Testnet),
            "testnet seeds directly at its per-network floor"
        );
        assert!(!sdk.version_pinned);
    }

    /// Every network's startup default is protocol version 14. It is a default,
    /// not the oldest version a chain can run.
    #[test]
    fn test_per_network_floors() {
        for network in [
            Network::Mainnet,
            Network::Testnet,
            Network::Devnet,
            Network::Regtest,
        ] {
            assert_eq!(
                min_protocol_version(network),
                dpp::version::v14::PROTOCOL_VERSION_14,
                "{network} must start at protocol version 14 by default"
            );
        }
        let sdk = SdkBuilder::new_mock()
            .with_network(Network::Devnet)
            .build()
            .expect("mock Sdk should be created");
        assert_eq!(
            sdk.protocol_version_number(),
            min_protocol_version(Network::Devnet)
        );
        assert!(!sdk.version_pinned);
    }

    /// Protocol version 14 refuses `ShieldFromAssetLock` version 0. An unpinned SDK
    /// that has verified no answer yet must already select version 1, the version
    /// the transition's builders read from this table, or a transfer built before
    /// the first proved read is refused by the network.
    #[test]
    fn should_select_shield_from_asset_lock_version_1_before_any_proved_read() {
        for network in [
            Network::Mainnet,
            Network::Testnet,
            Network::Devnet,
            Network::Regtest,
        ] {
            let sdk = SdkBuilder::new_mock()
                .with_network(network)
                .build()
                .expect("mock Sdk should be created");
            assert_eq!(
                sdk.version()
                    .dpp
                    .state_transition_serialization_versions
                    .shield_from_asset_lock_state_transition
                    .default_current_version,
                1,
                "a fresh {network} SDK must select the version the network accepts"
            );
        }
    }

    /// The observer fires once per upward ratchet with the new version, and stays
    /// silent for the inputs the ratchet rejects (equal, lower, zero, unknown).
    #[test]
    fn test_protocol_version_observer_fires_only_on_upward_ratchet() {
        use dpp::version::PlatformVersion;
        use std::sync::Mutex;
        let seen: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
        let observer = {
            let seen = Arc::clone(&seen);
            Arc::new(move |version: u32| {
                seen.lock().expect("observer log lock").push(version);
            })
        };
        let sdk = SdkBuilder::new_mock()
            .with_protocol_version_observer(observer)
            .build()
            .expect("mock Sdk should be created");
        let floor = min_protocol_version(Network::Mainnet);
        let target = dpp::version::v15::PROTOCOL_VERSION_15;
        assert!(target > floor, "ratchet target must exceed the floor");

        sdk.maybe_update_protocol_version(floor);
        sdk.maybe_update_protocol_version(floor - 1);
        sdk.maybe_update_protocol_version(0);
        sdk.maybe_update_protocol_version(dpp::version::LATEST_VERSION + 1);
        assert!(
            seen.lock().expect("observer log lock").is_empty(),
            "rejected inputs must not notify the observer"
        );

        sdk.maybe_update_protocol_version(target);
        sdk.maybe_update_protocol_version(target);
        assert_eq!(
            *seen.lock().expect("observer log lock"),
            vec![target],
            "one upward step must notify exactly once"
        );

        // Clones share the observer, and a pinned SDK never ratchets.
        let clone = sdk.clone();
        assert!(clone.protocol_version_observer.is_some());
        let pinned = SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(floor).expect("floor PV exists"))
            .with_protocol_version_observer(Arc::new(|_| panic!("pinned SDK must not ratchet")))
            .build()
            .expect("mock Sdk should be created");
        pinned.maybe_update_protocol_version(target);
    }

    #[test_matrix([90,91,100,109,110], 100, 10, false; "valid time")]
    #[test_matrix([0,89,111], 100, 10, true; "invalid time")]
    #[test_matrix([0,100], [0,100], 100, false; "zero time")]
    #[test_matrix([99,101], 100, 0, true; "zero tolerance")]
    fn test_verify_metadata_time(
        received_time: u64,
        now_time: u64,
        tolerance: u64,
        expect_err: bool,
    ) {
        let metadata = ResponseMetadata {
            time_ms: received_time,
            ..Default::default()
        };

        let result = super::verify_metadata_time(&metadata, now_time, tolerance);

        assert_eq!(result.is_err(), expect_err);
    }

    // -----------------------------------------------------------------
    // refresh_protocol_version
    // -----------------------------------------------------------------

    /// Register a proven `ExtendedEpochInfo::fetch_current` expectation on the
    /// mock SDK. The mock injects `LATEST_VERSION` into the proven response's
    /// metadata, so consuming this expectation drives `refresh_protocol_version`
    /// through the same verified `maybe_update_protocol_version` ratchet a real
    /// quorum-signed response would — the exact path production relies on.
    pub(crate) async fn expect_epoch_refresh(sdk: &mut super::Sdk) {
        use crate::platform::types::epoch::EpochQuery;
        use crate::platform::LimitQuery;
        use dpp::block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo};
        use drive_proof_verifier::types::ExtendedEpochInfos;

        // Must match the two queries `ExtendedEpochInfo::fetch_current` issues: a
        // genesis probe, then a two-epoch ascending confirmation from the hinted
        // current epoch (mock expectation metadata reports epoch 0, so the hint is
        // 0). The confirmation answers with epoch 0 alone, which is how a real
        // proof says "no epoch above 0 has started".
        let probe_query = LimitQuery {
            query: EpochQuery::genesis(),
            limit: Some(1),
            start_info: None,
        };
        let confirmation_query = LimitQuery {
            query: EpochQuery::ascending_from(0),
            limit: Some(2),
            start_info: None,
        };

        let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
            index: 0,
            first_block_time: 0,
            first_block_height: 0,
            first_core_block_height: 0,
            fee_multiplier_permille: 0,
            protocol_version: dpp::version::LATEST_VERSION,
        });

        sdk.mock()
            .expect_fetch::<ExtendedEpochInfo, _>(probe_query, Some(epoch.clone()))
            .await
            .expect("register epoch probe expectation");
        sdk.mock()
            .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
                confirmation_query,
                Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
            )
            .await
            .expect("register epoch refresh expectation");
    }

    /// Seeded below `LATEST_VERSION`, a proven refresh ratchets the SDK up to the
    /// network's version through the *verified* metadata path (the mock injects
    /// `LATEST_VERSION` into the proven response's metadata, exactly as a real
    /// quorum-signed response would). Mirrors the testnet shielded-fee
    /// under-reservation regression.
    #[tokio::test]
    async fn test_refresh_ratchets_up_via_proven_query() {
        let mut sdk = mock_sdk_with_auto_detect(super::min_protocol_version(Network::Mainnet));
        assert_eq!(
            sdk.protocol_version_number(),
            super::min_protocol_version(Network::Mainnet)
        );

        expect_epoch_refresh(&mut sdk).await;

        let resulting = sdk
            .refresh_protocol_version()
            .await
            .expect("refresh should succeed");

        assert_eq!(
            resulting,
            dpp::version::LATEST_VERSION,
            "returned version must reflect the ratchet to the network's latest"
        );
        assert_eq!(sdk.protocol_version_number(), dpp::version::LATEST_VERSION);
        assert_eq!(sdk.version().protocol_version, dpp::version::LATEST_VERSION);
    }

    /// A pinned (explicit `with_version`) SDK has opted out of version tracking:
    /// `refresh_protocol_version` short-circuits to a no-op that returns the
    /// pinned version without issuing any network request — so it succeeds even
    /// with no mock expectation registered.
    #[tokio::test]
    async fn test_refresh_leaves_pinned_sdk_unchanged() {
        use dpp::version::PlatformVersion;

        // Pin at the mainnet default version.
        let pinned = PlatformVersion::get(min_protocol_version(Network::Mainnet))
            .expect("mainnet-floor PV exists");
        let sdk = SdkBuilder::new_mock()
            .with_version(pinned)
            .build()
            .expect("mock Sdk should be created");
        assert_eq!(sdk.protocol_version_number(), pinned.protocol_version);
        assert!(sdk.version_pinned);

        // No expectation registered: a pinned refresh must not even attempt the
        // query, so this returns Ok with the pinned version unchanged.
        let resulting = sdk
            .refresh_protocol_version()
            .await
            .expect("pinned refresh is a no-op and must not error");

        assert_eq!(
            resulting, pinned.protocol_version,
            "pinned version must not move"
        );
        assert_eq!(sdk.protocol_version_number(), pinned.protocol_version);
    }

    /// When the proven query is unavailable (no mock expectation, so the fetch
    /// errors), refresh is non-fatal and does *not* fall back to an unverified
    /// version: it leaves the stored version exactly where it was. There is no
    /// runtime clamp — the auto-detect ratchet only ever moves it upward.
    #[tokio::test]
    async fn test_refresh_query_unavailable_keeps_current_version() {
        let starting = min_protocol_version(Network::Mainnet);
        let sdk = mock_sdk_with_auto_detect(starting);
        assert_eq!(sdk.protocol_version_number(), starting);

        let resulting = sdk
            .refresh_protocol_version()
            .await
            .expect("refresh is best-effort and must not error when the query fails");

        assert_eq!(
            resulting, starting,
            "a failed refresh must leave the stored version untouched (no fallback)"
        );
        assert_eq!(sdk.protocol_version_number(), starting);
    }
}

#[cfg(test)]
mod nonce_give_back_tests {
    use crate::error::Error;
    use crate::SdkBuilder;
    use dpp::prelude::Identifier;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::StateTransition;
    use drive_proof_verifier::types::{IdentityContractNonceFetcher, IdentityNonceFetcher};

    fn signed() -> StateTransition {
        StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransitionV0::default().into(),
        )
    }

    /// A builder that fails to sign gives its nonce back: the next builder is
    /// handed the same nonce. One that signs keeps it, whatever happens to the
    /// transition after.
    #[tokio::test]
    async fn should_give_back_the_nonce_of_a_transition_that_failed_to_sign() {
        let identity_id = Identifier::from([1; 32]);
        let contract_id = Identifier::from([2; 32]);
        let mut sdk = SdkBuilder::new_mock().build().expect("a mock SDK");
        sdk.mock()
            .expect_fetch(identity_id, Some(IdentityNonceFetcher(3)))
            .await
            .expect("expects the identity nonce read");
        sdk.mock()
            .expect_fetch(
                (identity_id, contract_id),
                Some(IdentityContractNonceFetcher(7)),
            )
            .await
            .expect("expects the identity contract nonce read");

        let failed = sdk
            .sign_with_identity_nonce(identity_id, None, |nonce| async move {
                assert_eq!(nonce, 4);
                Err::<StateTransition, _>(Error::Generic("the signer refused".to_string()))
            })
            .await;
        assert!(failed.is_err());
        sdk.sign_with_identity_nonce(identity_id, None, |nonce| async move {
            assert_eq!(nonce, 4, "the nonce given back is handed out again");
            Ok(signed())
        })
        .await
        .expect("signed");
        assert_eq!(
            sdk.get_identity_nonce(identity_id, true, None)
                .await
                .unwrap(),
            5,
            "a signed transition keeps its nonce"
        );

        let failed = sdk
            .sign_with_identity_contract_nonce(identity_id, contract_id, None, |nonce| async move {
                assert_eq!(nonce, 8);
                Err::<StateTransition, _>(Error::Generic("the signer refused".to_string()))
            })
            .await;
        assert!(failed.is_err());
        sdk.sign_with_identity_contract_nonce(identity_id, contract_id, None, |nonce| async move {
            assert_eq!(nonce, 8, "the nonce given back is handed out again");
            Ok(signed())
        })
        .await
        .expect("signed");
        assert_eq!(
            sdk.get_identity_contract_nonce(identity_id, contract_id, true, None)
                .await
                .unwrap(),
            9
        );
    }

    /// A builder dropped while it signs gives nothing back: the nonce stays
    /// unused, as a failed send leaves it, and the next builder is handed the
    /// one after it.
    #[tokio::test]
    async fn should_give_back_nothing_when_a_builder_is_dropped_while_it_signs() {
        let identity_id = Identifier::from([1; 32]);
        let mut sdk = SdkBuilder::new_mock().build().expect("a mock SDK");
        sdk.mock()
            .expect_fetch(identity_id, Some(IdentityNonceFetcher(3)))
            .await
            .expect("expects the identity nonce read");

        let entered = tokio::sync::Notify::new();
        {
            let signing = sdk.sign_with_identity_nonce(identity_id, None, |_| async {
                entered.notify_one();
                std::future::pending::<Result<StateTransition, Error>>().await
            });
            tokio::select! {
                _ = signing => unreachable!("the signer never answers"),
                _ = entered.notified() => {}
            }
        }
        assert_eq!(
            sdk.get_identity_nonce(identity_id, true, None)
                .await
                .unwrap(),
            5
        );
    }

    /// Every SDK builder reserves its nonce through `sign_with_identity_nonce` or
    /// `sign_with_identity_contract_nonce`, so a signing failure gives it back. Outside test
    /// code, the crate reads the nonce cache directly only in these places, each for its
    /// reason:
    ///
    /// * `sdk.rs`, twice: the public `Sdk::get_identity_nonce` and
    ///   `Sdk::get_identity_contract_nonce`, for callers outside the SDK's builders, which the
    ///   window recovery covers.
    /// * `platform/transition/vote.rs`, once: masternode votes, kept on their own path, which
    ///   refreshes the nonce when a send fails.
    ///
    /// A builder added later that reads the cache directly fails this test: route it through
    /// the helpers, or add it here with its reason.
    #[test]
    fn should_reserve_builder_nonces_only_through_the_signing_helpers() {
        use std::collections::BTreeMap;
        use std::path::{Path, PathBuf};

        fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("a source directory") {
                let path = entry.expect("a directory entry").path();
                if path.is_dir() {
                    rust_files(&path, files);
                } else if path.extension().is_some_and(|extension| extension == "rs")
                    // A module of tests alone.
                    && path.file_name().is_some_and(|name| name != "tests.rs")
                {
                    files.push(path);
                }
            }
        }

        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&source, &mut files);
        let mut readers = BTreeMap::new();
        for file in files {
            let text = std::fs::read_to_string(&file).expect("a source file");
            // A file's inline test modules follow its code: it is read up to the first one.
            let lines: Vec<&str> = text.lines().collect();
            let test_module = lines.iter().enumerate().position(|(at, line)| {
                let line = line.trim_start();
                (line.starts_with("#[cfg(test)]") || line.starts_with("#[cfg(all(test"))
                    && lines[at + 1..]
                        .iter()
                        .map(|line| line.trim_start())
                        .find(|line| !line.is_empty() && !line.starts_with("#["))
                        .is_some_and(|line| {
                            // An inline module: one declared here, kept in its own file, is
                            // read as a file of its own.
                            (line.starts_with("mod ")
                                || line.starts_with("pub mod ")
                                || line.starts_with("pub(crate) mod "))
                                && line.ends_with('{')
                        })
            });
            let code = lines[..test_module.unwrap_or(lines.len())].join("\n");
            let calls = code.matches(".get_identity_nonce(").count()
                + code.matches(".get_identity_contract_nonce(").count();
            if calls > 0 {
                let relative = file
                    .strip_prefix(&source)
                    .expect("under src")
                    .to_string_lossy()
                    .replace('\\', "/");
                readers.insert(relative, calls);
            }
        }
        assert_eq!(
            readers,
            BTreeMap::from([
                ("platform/transition/vote.rs".to_string(), 1),
                ("sdk.rs".to_string(), 2),
            ])
        );
    }
}
