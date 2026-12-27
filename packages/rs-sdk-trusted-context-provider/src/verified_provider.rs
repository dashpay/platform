//! A context provider whose Platform quorum keys are proven, not trusted.
//!
//! [`VerifiedHttpContextProvider`] starts from a checkpoint: a ChainLocked
//! Core block and the quorum and masternode Merkle roots its coinbase commits
//! to. The checkpoint is trust configuration, embedded in this crate per
//! network or supplied by the application. When the SDK meets a Platform
//! quorum it has no key for, the provider asks a relay for a `DASHNC02` proof
//! (DIP 175) and believes the key only if the proof verifies from a state it
//! already trusts. Relays are untrusted byte sources; a lying relay can delay
//! requests but cannot make the SDK accept a forged key or ban honest nodes.

use crate::get_quorum_base_url;
use crate::known_contracts::{held_token_configuration, hold_unless_newer_held};
use crate::proof_fetches::{ProofFetches, Timing, DKG_INTERVAL_BLOCKS};
use crate::proof_transport::ProofTransport;
use crate::system_contracts::{
    is_inactive_system_contract, platform_activation_height, system_data_contract,
};
use dash_context_provider::{ContextProvider, ContextProviderError, QuorumKeyFuture};
use dash_core_proof::{ProofNetwork, State};
use dpp::dashcore::sml::llmq_type::network::NetworkLLMQExt;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::TokenConfiguration;
use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
use dpp::version::PlatformVersion;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use thiserror::Error;
use url::{Host, Url};

/// Most relays one provider asks.
const MAX_SOURCES: usize = 8;

/// How many proven quorum keys a provider keeps unless told otherwise: above
/// the 24 active Platform quorums a provider requires, so a quorum that just
/// rotated out is not proven again at once.
pub const DEFAULT_QUORUM_KEY_CACHE_SIZE: NonZeroUsize = match NonZeroUsize::new(32) {
    Some(size) => size,
    None => unreachable!(),
};

/// The embedded mainnet checkpoint, Core `ProofState` JSON.
const MAINNET_CHECKPOINT: &str = include_str!("../checkpoints/mainnet.json");
/// The embedded testnet checkpoint, Core `ProofState` JSON.
const TESTNET_CHECKPOINT: &str = include_str!("../checkpoints/testnet.json");

/// Why a [`VerifiedHttpContextProvider`] could not be built.
#[derive(Debug, Error)]
pub enum VerifiedContextProviderError {
    /// Only mainnet and testnet have the fixed ChainLock quorum types the
    /// proof format relies on.
    #[error("unsupported network for verified quorum keys: {0:?}")]
    UnsupportedNetwork(Network),

    /// The checkpoint is malformed, outside the supported era or for another
    /// network.
    #[error("invalid checkpoint: {0}")]
    InvalidCheckpoint(String),

    /// A relay URL is not one the provider may ask.
    #[error("invalid proof source: {0}")]
    InvalidSource(String),

    /// The key cache cannot hold every active Platform quorum.
    #[error("a cache of {given} quorum keys cannot hold the {minimum} active Platform quorums")]
    CacheTooSmall { given: usize, minimum: usize },

    /// The HTTP client could not be built.
    #[error("HTTP client error: {0}")]
    Http(#[from] reqwest::Error),
}

/// A [`ContextProvider`] that serves Platform quorum keys only after proving
/// them with DIP 175 proofs from a checkpoint.
///
/// Opt in with `SdkBuilder::with_context_provider` or
/// `Sdk::set_context_provider`. Clones share their caches.
///
/// Quorum keys:
/// * [`get_quorum_public_key`](ContextProvider::get_quorum_public_key) serves
///   a cached key for a Core height `H` only when verified proofs show that
///   the quorum was mined by `H` and active at some height in `[H - 24, H]`:
///   among the targets whose quorum roots opened the quorum, the lowest is at
///   or below `H` and the highest at or above `H - 24`. Otherwise it reports
///   the source as unavailable, and the SDK calls
///   [`fetch_quorum_public_key`](ContextProvider::fetch_quorum_public_key).
/// * The fetch POSTs to each source's `/proofs`, verifies the proof from a
///   verified state below the height, caches the key and returns it once the
///   targets serve the height. Any failure (timeouts, HTTP errors, oversize
///   or invalid proofs, a proof of another quorum) is reported as an
///   unavailable source, so the SDK moves to another node without banning
///   the one that named the quorum.
/// * A quorum of a type other than the network's Platform type is rejected
///   as invalid and never fetched.
///
/// Why this is evidence: Platform quorums do not rotate. The active set at a
/// height is the newest quorums mined by it, so a quorum enters when it is
/// mined and never returns once it leaves. A quorum in the quorum roots of
/// two targets was therefore active at every height between them. All
/// targets are proven from one checkpoint through ChainLocks, so they lie on
/// one chain. A target above `H` is never evidence that the quorum existed at
/// `H`.
///
/// The 24 blocks, one DKG interval of the Platform quorum types, cover how
/// Drive rotates validator sets: it moves off its quorum only at the end of
/// the first block whose Core height drops that quorum from the active set
/// (`validator_set_update_v2`, in
/// `rs-drive-abci/src/execution/platform_events/block_end/validator_set_update/v2/mod.rs`).
/// That block reports a Core height at which Core has just rotated its
/// signing quorum out. If the Core height jumps by more than 24 between two
/// Platform blocks, for example on the first block after a long idle period
/// or a halt, that one block's responses cannot be verified until the next
/// Platform block; the provider reports the source as unavailable, so no
/// node is banned.
///
/// Serving costs about one small proof per 24 Core blocks per quorum in use.
/// The first proof asks for the height itself, which Core usually answers
/// with a target exactly there, since Platform's Core height is ChainLocked.
/// Past one interval above the highest target, a proof of the relay's latest
/// ChainLock usually follows, which serves the next 24 heights or more.
/// When a relay answers with a target above the height, because that height
/// has no ChainLock of its own, the target is kept as evidence and the relay
/// is asked again for a target up to one DKG interval below the height,
/// which serves it by itself.
///
/// Fetches are shared per quorum, requests for at most two quorums are in
/// flight at once, relays that cannot serve a quorum are left out of its fetch,
/// failing relays and quorums at a height whose fetch failed cool down, and
/// each fetch has a 70 s deadline. Freshness of responses is the SDK's
/// concern, not the provider's.
///
/// A proof is verified on the task that polls the fetch, one chain link at a
/// time, yielding to the executor every 10 ms. A link costs about 4 ms
/// natively and 10 ms in a browser. A relay that sends a long valid chain
/// slows that fetch down but does not stall other tasks, timers or a
/// browser's event loop.
///
/// Keys are proven for the Core height Platform reports. If Platform halts,
/// that height stops while Core moves on; a quorum not cached before the halt
/// is still proven with a proof whose target is that height, as long as the
/// relay's Core still has that ChainLock.
///
/// A proof grows with the age of its starting state. Long-lived applications
/// should persist [`continuation`](Self::continuation) and start the next
/// session from it ([`StartingPoint::Continuation`]). Persisting
/// [`latest_verified_state`](Self::latest_verified_state) as the next
/// checkpoint instead would strand that session: a proof starts from a state
/// below the height it serves, and the newest state is often the relay's tip,
/// above the Core height Platform reports, so no key at or below it could be
/// proven until Platform passes it.
///
/// The public mainnet relay currently answers `/proofs` with HTTP 403, so on
/// mainnet [`new`](Self::new) builds but fetches fail until a relay serves
/// proofs; pass working sources in [`VerifiedProviderOptions`].
///
/// Data contracts and token configurations come from the known caches below
/// and the system contracts enabled by cargo features; nothing else is
/// fetched.
#[derive(Clone)]
pub struct VerifiedHttpContextProvider {
    inner: Arc<Inner>,
}

struct Inner {
    network: Network,
    sources: Vec<Url>,
    fetches: Arc<ProofFetches>,
    /// The lowest Core height of a response whose signature verified with a
    /// key this provider served, or `u32::MAX`; see
    /// [`VerifiedHttpContextProvider::continuation`].
    lowest_verified_core_height: AtomicU32,
    known_contracts: Mutex<HashMap<Identifier, Arc<DataContract>>>,
    known_token_configurations: Mutex<HashMap<Identifier, TokenConfiguration>>,
}

/// Lock a cache; every update under these locks completes before release.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a session of a [`VerifiedHttpContextProvider`] starts proving from.
///
/// Both are trust configuration: they decide which chain keys are proven
/// from, so they must come from this provider in an earlier session, or from
/// another provider verified from a checkpoint the application trusts, or be
/// a ChainLocked block the application checked independently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartingPoint {
    /// A single state, such as a block the application checked itself.
    Checkpoint(State),
    /// Where an earlier session got to, from
    /// [`continuation`](VerifiedHttpContextProvider::continuation).
    Continuation(Continuation),
}

/// What a session of a [`VerifiedHttpContextProvider`] verified, for the next
/// session to start from: an anchor more than one DKG interval below the
/// heights that session will meet, so it can prove a key whose evidence lies
/// up to that interval below them (or the session's own checkpoint when no
/// kept state is that far below, as with a recent custom checkpoint), and
/// the newer states, so its proofs stay short.
///
/// Serialized as `{ "anchor": state, "states": [state, ...] }`, each state in
/// the Core `ProofState` JSON form a checkpoint takes. Every state is trust
/// configuration, as a checkpoint is: only pass back a continuation this
/// provider produced, or one from another provider verified from a
/// checkpoint you trust.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Continuation {
    /// The state the next session's proofs start from when no newer state
    /// is below the height they serve; it becomes that session's checkpoint.
    pub anchor: State,
    /// Verified states above the anchor, in ascending order of height.
    pub states: Vec<State>,
}

/// Overrides for [`VerifiedHttpContextProvider::with_options`]. Each field
/// left `None` takes the provider's default.
#[derive(Clone, Debug, Default)]
pub struct VerifiedProviderOptions {
    /// Where proofs start. Default: the checkpoint this crate embeds for the
    /// network.
    pub start: Option<StartingPoint>,
    /// 1 to 8 relay base URLs whose `/proofs` endpoint serves Core's
    /// `getquorumproofchain` bootstrap proofs. They must be `https`, except
    /// on loopback hosts, and distinct; hosts are not resolved. Default: the
    /// network's public quorum service.
    pub sources: Option<Vec<String>>,
    /// How many proven quorum keys are kept: at least the number of active
    /// Platform quorums (24 on mainnet and testnet). Default:
    /// [`DEFAULT_QUORUM_KEY_CACHE_SIZE`].
    pub cache_size: Option<NonZeroUsize>,
}

fn proof_network(network: Network) -> Result<ProofNetwork, VerifiedContextProviderError> {
    match network {
        Network::Mainnet => Ok(ProofNetwork::Mainnet),
        Network::Testnet => Ok(ProofNetwork::Testnet),
        other => Err(VerifiedContextProviderError::UnsupportedNetwork(other)),
    }
}

/// A checkpoint a proof can start from.
fn validated(checkpoint: State) -> Result<State, VerifiedContextProviderError> {
    checkpoint
        .validate()
        .map_err(|error| VerifiedContextProviderError::InvalidCheckpoint(error.to_string()))?;
    Ok(checkpoint)
}

/// A state a proof can start from, for `network`.
fn validated_for(state: State, network: Network) -> Result<State, VerifiedContextProviderError> {
    let expected = proof_network(network)?;
    let state = validated(state)?;
    if state.network != expected {
        return Err(VerifiedContextProviderError::InvalidCheckpoint(format!(
            "state at height {} is for {:?}, provider for {network:?}",
            state.height, state.network
        )));
    }
    Ok(state)
}

/// The checkpoint and the later states a starting point stands for, each
/// checked as a checkpoint is. A continuation's states must lie above its
/// anchor, lowest first, at distinct heights.
fn starting_states(
    start: StartingPoint,
    network: Network,
) -> Result<(State, Vec<State>), VerifiedContextProviderError> {
    let (checkpoint, states) = match start {
        StartingPoint::Checkpoint(checkpoint) => (checkpoint, Vec::new()),
        StartingPoint::Continuation(Continuation { anchor, states }) => (anchor, states),
    };
    let checkpoint = validated_for(checkpoint, network)?;
    let mut below = checkpoint.height;
    let states = states
        .into_iter()
        .map(|state| {
            let state = validated_for(state, network)?;
            if state.height <= below {
                return Err(VerifiedContextProviderError::InvalidCheckpoint(format!(
                    "continuation state at height {} is not above the anchor and the states \
                     before it (at {below})",
                    state.height
                )));
            }
            below = state.height;
            Ok(state)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((checkpoint, states))
}

/// Parse a relay base URL. It must be absolute `https`, or `http` to a
/// loopback host, and carry no credentials, query or fragment. The host is
/// not resolved.
fn parse_source(text: &str) -> Result<Url, VerifiedContextProviderError> {
    let invalid =
        |why: &str| VerifiedContextProviderError::InvalidSource(format!("'{text}' {why}"));
    let url = Url::parse(text).map_err(|error| invalid(&format!("is not a URL: {error}")))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("must not carry credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("must not carry a query or fragment"));
    }
    let loopback = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => return Err(invalid("has no host")),
    };
    match url.scheme() {
        "https" => Ok(url),
        "http" if loopback => Ok(url),
        "http" => Err(invalid("must use https unless it is a loopback address")),
        _ => Err(invalid("must use https")),
    }
}

/// The `/proofs` endpoint under a relay base URL.
fn proofs_endpoint(source: &Url) -> Result<Url, VerifiedContextProviderError> {
    let mut endpoint = source.clone();
    endpoint
        .path_segments_mut()
        .map_err(|()| {
            VerifiedContextProviderError::InvalidSource(format!("'{source}' cannot be a base"))
        })?
        .pop_if_empty()
        .push("proofs");
    Ok(endpoint)
}

impl VerifiedHttpContextProvider {
    /// A provider for mainnet or testnet that starts from the embedded
    /// checkpoint and asks the network's public quorum service. Makes no
    /// network request.
    ///
    /// `cache_size` is how many proven quorum keys are kept. It must be at
    /// least the number of active Platform quorums (24 on mainnet and
    /// testnet), or building fails with
    /// [`CacheTooSmall`](VerifiedContextProviderError::CacheTooSmall); 32 or
    /// more avoids proving keys again after eviction.
    pub fn new(
        network: Network,
        cache_size: NonZeroUsize,
    ) -> Result<Self, VerifiedContextProviderError> {
        Self::with_options(
            network,
            VerifiedProviderOptions {
                cache_size: Some(cache_size),
                ..Default::default()
            },
        )
    }

    /// A provider that starts from `checkpoint` and asks `sources`, 1 to 8
    /// relay base URLs whose `/proofs` endpoint serves Core's
    /// `getquorumproofchain` bootstrap proofs.
    ///
    /// The checkpoint is trust configuration: a ChainLocked block the
    /// application checked independently. To resume where an earlier session
    /// got to, start from its [`continuation`](Self::continuation) with
    /// [`with_options`](Self::with_options) instead. Sources must be `https`,
    /// except on loopback hosts, and distinct. Hosts are not resolved here.
    /// `cache_size` is as for [`new`](Self::new).
    pub fn with_checkpoint(
        network: Network,
        checkpoint: State,
        sources: Vec<String>,
        cache_size: NonZeroUsize,
    ) -> Result<Self, VerifiedContextProviderError> {
        Self::with_options(
            network,
            VerifiedProviderOptions {
                start: Some(StartingPoint::Checkpoint(checkpoint)),
                sources: Some(sources),
                cache_size: Some(cache_size),
            },
        )
    }

    /// A provider for mainnet or testnet with the defaults
    /// [`VerifiedProviderOptions`] does not override: the embedded
    /// checkpoint, the network's public quorum service and
    /// [`DEFAULT_QUORUM_KEY_CACHE_SIZE`]. Makes no network request.
    ///
    /// A [`StartingPoint::Continuation`] is checked as a checkpoint is,
    /// state by state: each must be valid and for this network, and the
    /// states must lie above the anchor in ascending order of height. Only
    /// the newest states a provider keeps are taken.
    pub fn with_options(
        network: Network,
        options: VerifiedProviderOptions,
    ) -> Result<Self, VerifiedContextProviderError> {
        let start = match options.start {
            Some(start) => start,
            None => StartingPoint::Checkpoint(Self::embedded_checkpoint(network)?),
        };
        let sources = match options.sources {
            Some(sources) => sources,
            None => vec![get_quorum_base_url(network, None)
                .map_err(|_| VerifiedContextProviderError::UnsupportedNetwork(network))?],
        };
        Self::build(
            network,
            start,
            sources,
            options.cache_size.unwrap_or(DEFAULT_QUORUM_KEY_CACHE_SIZE),
            Timing::default(),
        )
    }

    fn build(
        network: Network,
        start: StartingPoint,
        sources: Vec<String>,
        cache_size: NonZeroUsize,
        timing: Timing,
    ) -> Result<Self, VerifiedContextProviderError> {
        let (checkpoint, states) = starting_states(start, network)?;
        if !(1..=MAX_SOURCES).contains(&sources.len()) {
            return Err(VerifiedContextProviderError::InvalidSource(format!(
                "{} sources given, expected 1 to {MAX_SOURCES}",
                sources.len()
            )));
        }
        let sources = sources
            .iter()
            .map(|source| parse_source(source))
            .collect::<Result<Vec<_>, _>>()?;
        let endpoints = sources
            .iter()
            .map(proofs_endpoint)
            .collect::<Result<Vec<_>, _>>()?;
        // Compared as endpoints: `/a` and `/a/` are one relay.
        if let Some(index) =
            (0..endpoints.len()).find(|&index| endpoints[..index].contains(&endpoints[index]))
        {
            return Err(VerifiedContextProviderError::InvalidSource(format!(
                "'{}' is given twice",
                sources[index]
            )));
        }

        let platform_type = network.platform_type();
        let params = platform_type.params();
        // The SDK reads a key it just fetched back for a second verification.
        // A cache smaller than the active quorums could evict it before then.
        let minimum = params.signing_active_quorum_count as usize;
        if cache_size.get() < minimum {
            return Err(VerifiedContextProviderError::CacheTooSmall {
                given: cache_size.get(),
                minimum,
            });
        }
        // How far apart two heights may be for a running or failed fetch of a
        // quorum at one to count for the other: about how long a Platform
        // quorum stays active. It is among the newest
        // `signing_active_quorum_count` quorums, one is formed every DKG
        // interval, and one more interval covers a quorum mined late in it.
        // This bounds requests; it never decides which key is served.
        let window = u32::from(params.dkg_interval)
            .saturating_mul(u32::from(params.signing_active_quorum_count).saturating_add(1));
        let fetches = ProofFetches::new(
            u32::from(u8::from(platform_type)),
            window,
            checkpoint,
            endpoints,
            cache_size,
            ProofTransport::new()?,
            timing,
        );
        fetches.resume(states);
        Ok(Self {
            inner: Arc::new(Inner {
                network,
                sources,
                fetches: Arc::new(fetches),
                lowest_verified_core_height: AtomicU32::new(u32::MAX),
                known_contracts: Mutex::new(HashMap::new()),
                known_token_configurations: Mutex::new(HashMap::new()),
            }),
        })
    }

    /// The checkpoint this crate embeds for `network`, validated.
    pub fn embedded_checkpoint(network: Network) -> Result<State, VerifiedContextProviderError> {
        let json = match proof_network(network)? {
            ProofNetwork::Mainnet => MAINNET_CHECKPOINT,
            ProofNetwork::Testnet => TESTNET_CHECKPOINT,
        };
        serde_json::from_str(json)
            .map_err(|error| VerifiedContextProviderError::InvalidCheckpoint(error.to_string()))
            .and_then(validated)
    }

    /// The checkpoint the provider was built with.
    pub fn checkpoint(&self) -> &State {
        self.inner.fetches.checkpoint()
    }

    /// The highest state a proof has verified, or the checkpoint.
    ///
    /// For information: to start the next session from where this one got
    /// to, persist [`continuation`](Self::continuation) instead. This state is
    /// often the relay's tip, above the Core height Platform reports, and a
    /// session started from it alone cannot prove a key at or below it.
    pub fn latest_verified_state(&self) -> State {
        self.inner.fetches.latest_state()
    }

    /// Where this session got to, for the next one to start from with
    /// [`StartingPoint::Continuation`].
    ///
    /// The anchor is the newest verified state strictly below one DKG
    /// interval (24 blocks) under the lowest Core height of a response the
    /// SDK verified with this provider's keys (reported through
    /// [`core_height_verified`](ContextProvider::core_height_verified)), or
    /// this provider's checkpoint when none was verified or no state is kept
    /// below that height. `states` are the verified states kept above the
    /// anchor, lowest first; proofs mostly start from the newest one below
    /// their height, so they stay short.
    ///
    /// Why the next session can prove the heights it needs: a proof starts
    /// from a state strictly below its target, and the next session needs
    /// heights at or above Platform's Core height. A height counted here was
    /// signed by a Platform quorum as part of the state it committed, so
    /// Platform reached it, and Platform's Core height only rises: every
    /// height the next session needs is at or above the lowest one counted.
    /// A key is served for a height `H` up to one DKG interval past the
    /// highest target that opened its quorum, for the block on which Drive
    /// still signs with a quorum Core has just retired, so a response at `H`
    /// may have verified with a key whose only evidence is a target as low
    /// as `H - 24`; the quorum may be in no quorum root above that target.
    /// The next session proves such a key again by asking for a target at
    /// or above `H - 24`, from a state below it: the anchor is below it, and
    /// every state kept above the anchor is kept too. When the anchor is this
    /// provider's checkpoint and not below `H - 24`, as a recent custom
    /// checkpoint can be, it asks from the checkpoint for the target just
    /// above it, which every target verified from it was at or above too.
    /// Only verified responses count. The heights a key is looked up or
    /// fetched for come from responses not verified yet, so a forged
    /// response, or one that fails
    /// verification for any reason, never moves the anchor. Verified states
    /// above the heights counted, such as the relay's tip or a target above
    /// the height asked for, never become the anchor. A node answering from
    /// an older block only makes the anchor older, and proofs longer; in the
    /// next session, a node behind the height verified here may name a
    /// height at or below the anchor, which is then reported as unavailable
    /// and the SDK moves to another node.
    ///
    /// The anchor advances when the SDK verifies responses at heights more
    /// than one DKG interval above the states verified before them; until
    /// then it stays where the session started.
    pub fn continuation(&self) -> Continuation {
        let states = self.inner.fetches.states();
        let anchor = self
            .lowest_verified_core_height()
            .map(|lowest| lowest.saturating_sub(DKG_INTERVAL_BLOCKS))
            .and_then(|below| states.iter().rev().find(|state| state.height < below))
            .unwrap_or(self.checkpoint())
            .clone();
        let states = states
            .into_iter()
            .filter(|state| state.height > anchor.height)
            .collect();
        Continuation { anchor, states }
    }

    /// The lowest Core height of a response verified with this provider's
    /// keys this session, as reported through
    /// [`core_height_verified`](ContextProvider::core_height_verified), if
    /// any. [`continuation`](Self::continuation) anchors one DKG interval
    /// below it.
    pub fn lowest_verified_core_height(&self) -> Option<u32> {
        Some(
            self.inner
                .lowest_verified_core_height
                .load(Ordering::Relaxed),
        )
        .filter(|&height| height != u32::MAX)
    }

    /// The relay base URLs the provider asks.
    pub fn sources(&self) -> &[Url] {
        &self.inner.sources
    }

    /// How many proven quorum keys are cached.
    pub fn cached_quorum_count(&self) -> usize {
        self.inner.fetches.cached_quorum_count()
    }

    /// Set known contracts that will be served immediately.
    pub fn with_known_contracts(self, contracts: Vec<DataContract>) -> Self {
        self.add_known_contracts(contracts);
        self
    }

    /// Add a data contract to the known contracts cache, unless it holds one of
    /// a higher version under the same id, which another operation promoted:
    /// an older contract restored from a saved cache does not replace it.
    pub fn add_known_contract(&self, contract: DataContract) {
        hold_unless_newer_held(&mut lock(&self.inner.known_contracts), Arc::new(contract));
    }

    /// Add data contracts to the known contracts cache, each as
    /// [`Self::add_known_contract`] adds one.
    pub fn add_known_contracts(&self, contracts: Vec<DataContract>) {
        let mut known = lock(&self.inner.known_contracts);
        for contract in contracts {
            hold_unless_newer_held(&mut known, Arc::new(contract));
        }
    }

    /// Put a data contract in the known contracts cache in place of whatever it
    /// holds under its id, of any version: an explicit replacement by a holder
    /// that means it, such as one rolling back to a contract it bundles.
    /// [`Self::add_known_contract`] keeps a newer one instead.
    pub fn replace_known_contract(&self, contract: DataContract) {
        lock(&self.inner.known_contracts).insert(contract.id(), Arc::new(contract));
    }

    /// Insert a contract only when its version is strictly newer, returning
    /// the retained entry. Equal versions preserve the existing body.
    pub fn add_known_contract_if_newer(&self, contract: DataContract) -> Arc<DataContract> {
        let mut known = lock(&self.inner.known_contracts);
        let id = contract.id();
        if let Some(existing) = known.get(&id) {
            if existing.version() >= contract.version() {
                return Arc::clone(existing);
            }
        }
        let contract = Arc::new(contract);
        known.insert(id, Arc::clone(&contract));
        contract
    }

    /// A data contract from the known contracts cache.
    pub fn get_known_contract(&self, id: &Identifier) -> Option<Arc<DataContract>> {
        lock(&self.inner.known_contracts).get(id).cloned()
    }

    /// Remove a data contract from the known contracts cache, returning
    /// whether it was there.
    pub fn remove_known_contract(&self, id: &Identifier) -> bool {
        lock(&self.inner.known_contracts).remove(id).is_some()
    }

    /// Add a token configuration to the known token configurations cache.
    pub fn add_known_token_configuration(&self, token_id: Identifier, config: TokenConfiguration) {
        lock(&self.inner.known_token_configurations).insert(token_id, config);
    }

    /// Add token configurations to the known token configurations cache.
    pub fn add_known_token_configurations(&self, configs: Vec<(Identifier, TokenConfiguration)>) {
        lock(&self.inner.known_token_configurations).extend(configs);
    }
}

impl ContextProvider for VerifiedHttpContextProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        // A system contract not active yet is served under its id from no source
        if is_inactive_system_contract(id, platform_version) {
            return Ok(None);
        }
        if let Some(contract) = self.get_known_contract(id) {
            return Ok(Some(contract));
        }
        system_data_contract(id, platform_version)
    }

    /// Keeps a held contract of a higher version: a registration that waited
    /// on a fetch must not replace one another operation promoted meanwhile.
    fn register_data_contract(&self, contract: Arc<DataContract>) {
        hold_unless_newer_held(&mut lock(&self.inner.known_contracts), contract);
    }

    /// The token configuration registered under `token_id`, else the one in the known
    /// contract that defines the token, if any.
    fn get_token_configuration(
        &self,
        token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        let registered = lock(&self.inner.known_token_configurations)
            .get(token_id)
            .cloned();
        Ok(registered
            .or_else(|| held_token_configuration(&lock(&self.inner.known_contracts), token_id)))
    }

    fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        self.inner
            .fetches
            .lookup(quorum_type, quorum_hash, core_chain_locked_height)
    }

    fn fetch_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Option<QuorumKeyFuture> {
        if !self
            .inner
            .fetches
            .provable(quorum_type, core_chain_locked_height)
        {
            return None;
        }
        let fetches = Arc::clone(&self.inner.fetches);
        // Never `Ok(None)`: a proof can only show that a quorum exists, so a
        // failure to prove one says nothing about the node that named it.
        Some(Box::pin(async move {
            fetches
                .fetch(quorum_type, quorum_hash, core_chain_locked_height)
                .await
                .map(Some)
        }))
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(platform_activation_height(self.inner.network))
    }

    fn network(&self) -> Option<Network> {
        Some(self.inner.network)
    }

    /// Keys are proven for the heights in verified responses; without proofs
    /// nothing would be verified.
    fn requires_proofs(&self) -> bool {
        true
    }

    /// Counts the height for [`continuation`](Self::continuation)'s anchor,
    /// but only when this provider's cache serves the quorum's key for it,
    /// so this provider could have supplied the key the response verified
    /// with. A height reported for a quorum this provider does not serve
    /// there, by a combining provider that forwards too widely, is not
    /// counted; routing each height to the child that actually supplied the
    /// key is the combining provider's job.
    fn core_height_verified(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) {
        if self
            .inner
            .fetches
            .serves(quorum_type, quorum_hash, core_chain_locked_height)
        {
            self.inner
                .lowest_verified_core_height
                .fetch_min(core_chain_locked_height, Ordering::Relaxed);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    /// The token marketplace starts with `TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`, which no
    /// protocol version of this release reaches: the mock version with the marketplace.
    fn token_marketplace_version() -> &'static dpp::version::PlatformVersion {
        &platform_version::version::mocks::v6_test::TEST_PLATFORM_V6
    }

    use super::*;
    use crate::proof_fetches::{DKG_INTERVAL_BLOCKS, MAX_RECENT_STATES};
    use dash_core_proof::bootstrap;
    use dash_core_proof::{parse_commitment, rpc_hex, MAX_PROOF_BYTES, PROOF_MAGIC};
    use futures::future::join_all;
    use serde_json::{json, Value};
    use std::collections::VecDeque;
    use std::future::Future;
    use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::pin::{pin, Pin};
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::thread;
    use std::time::{Duration, Instant};

    /// A real `getquorumproofchain` result and the quorum it opens.
    struct Fixture {
        network: Network,
        checkpoint: State,
        bootstrap: Vec<u8>,
        target: State,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        key: [u8; 48],
    }

    fn fixture(network: Network) -> Fixture {
        let json = match network {
            Network::Mainnet => include_str!("../tests/data/proof-mainnet.json"),
            _ => include_str!("../tests/data/proof-testnet.json"),
        };
        fixture_from(network, json)
    }

    /// A second real testnet proof, from another checkpoint to a target two
    /// blocks below the testnet fixture's, which opens the same quorum.
    fn earlier_fixture() -> Fixture {
        fixture_from(
            Network::Testnet,
            include_str!("../tests/data/proof-testnet-no-links.json"),
        )
    }

    fn fixture_from(network: Network, json: &str) -> Fixture {
        let value: Value = serde_json::from_str(json).expect("fixture JSON");
        let state = |key: &str| serde_json::from_value::<State>(value[key].clone()).expect(key);
        let bootstrap = hex::decode(value["bootstrap_hex"].as_str().expect("bootstrap_hex"))
            .expect("bootstrap hex");
        let checkpoint = state("checkpoint");
        let verified = bootstrap::verify(&bootstrap, &checkpoint, 0).expect("fixture verifies");
        let commitment = parse_commitment(verified.records()[0].leaf).expect("a commitment");
        let mut quorum_hash = commitment.quorum_hash;
        quorum_hash.reverse();
        Fixture {
            network,
            checkpoint,
            target: state("target"),
            bootstrap,
            quorum_type: u32::from(commitment.quorum_type),
            quorum_hash,
            key: commitment.public_key,
        }
    }

    /// What the mock relay does with one connection.
    enum Answer {
        Reply {
            status: u16,
            headers: Vec<(&'static str, String)>,
            body: Vec<u8>,
        },
        /// A chunked body of `chunks` chunks of `size` bytes.
        Chunked { size: usize, chunks: usize },
        /// Read the request, then hold the connection open without answering.
        Hang(Duration),
        /// Answer with this status and body after a delay, without holding
        /// up later connections.
        Late(Duration, u16, Vec<u8>),
    }

    fn reply(status: u16, body: Vec<u8>) -> Answer {
        Answer::Reply {
            status,
            headers: Vec::new(),
            body,
        }
    }

    /// A relay on a loopback port that answers connections in order and
    /// records each request body. It stops after its answers, or when no
    /// connection comes for a while.
    struct MockRelay {
        url: String,
        requests: Arc<Mutex<Vec<(Instant, Value)>>>,
        most_open: Arc<AtomicUsize>,
    }

    /// Counts a connection as open until dropped.
    struct Open(Arc<AtomicUsize>);

    impl Drop for Open {
        fn drop(&mut self) {
            self.0.fetch_sub(1, AtomicOrdering::SeqCst);
        }
    }

    impl MockRelay {
        /// Answer connections in the order they arrive.
        fn spawn(answers: Vec<Answer>) -> Self {
            let count = answers.len();
            let mut answers = answers.into_iter();
            Self::serve(count, move |_| answers.next())
        }

        /// Answer each request from the queue of the quorum it names.
        fn spawn_by_quorum(queues: Vec<([u8; 32], Vec<Answer>)>) -> Self {
            let count = queues.iter().map(|(_, answers)| answers.len()).sum();
            let mut queues: HashMap<String, VecDeque<Answer>> = queues
                .into_iter()
                .map(|(hash, answers)| (hex::encode(hash), answers.into()))
                .collect();
            Self::serve(count, move |request| {
                let hash = request["quorumHash"].as_str()?;
                queues.get_mut(hash)?.pop_front()
            })
        }

        fn serve(
            count: usize,
            mut answer_for: impl FnMut(&Value) -> Option<Answer> + Send + 'static,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock relay");
            listener
                .set_nonblocking(true)
                .expect("make the mock relay bounded");
            let url = format!("http://{}", listener.local_addr().expect("relay address"));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let recorded = Arc::clone(&requests);
            let open = Arc::new(AtomicUsize::new(0));
            let most_open = Arc::new(AtomicUsize::new(0));
            let most = Arc::clone(&most_open);
            thread::spawn(move || {
                let mut answered = 0;
                while answered < count {
                    let Some(mut stream) = accept(&listener) else {
                        return;
                    };
                    let now_open = open.fetch_add(1, AtomicOrdering::SeqCst) + 1;
                    most.fetch_max(now_open, AtomicOrdering::SeqCst);
                    let guard = Open(Arc::clone(&open));
                    // A connection closed before it sent a request is not one.
                    let Some(body) = read_request(&stream) else {
                        continue;
                    };
                    answered += 1;
                    let answer = answer_for(&body);
                    lock(&recorded).push((Instant::now(), body));
                    let Some(answer) = answer else {
                        continue;
                    };
                    match answer {
                        Answer::Reply {
                            status,
                            headers,
                            body,
                        } => {
                            let mut head = format!(
                                "HTTP/1.1 {status} Mock\r\nConnection: close\r\n\
                                 Content-Type: application/octet-stream\r\n"
                            );
                            if !headers.iter().any(|(name, _)| *name == "Content-Length") {
                                head.push_str(&format!("Content-Length: {}\r\n", body.len()));
                            }
                            for (name, value) in headers {
                                head.push_str(&format!("{name}: {value}\r\n"));
                            }
                            head.push_str("\r\n");
                            // The client may hang up early; that is its right.
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&body);
                        }
                        Answer::Chunked { size, chunks } => {
                            let _ = stream.write_all(
                                b"HTTP/1.1 200 OK\r\nConnection: close\r\n\
                                  Transfer-Encoding: chunked\r\n\r\n",
                            );
                            let chunk = vec![0u8; size];
                            for _ in 0..chunks {
                                let written = stream
                                    .write_all(format!("{size:x}\r\n").as_bytes())
                                    .and_then(|()| stream.write_all(&chunk))
                                    .and_then(|()| stream.write_all(b"\r\n"));
                                if written.is_err() {
                                    break;
                                }
                            }
                            let _ = stream.write_all(b"0\r\n\r\n");
                        }
                        Answer::Hang(duration) => {
                            thread::spawn(move || {
                                thread::sleep(duration);
                                drop(stream);
                                drop(guard);
                            });
                        }
                        Answer::Late(delay, status, body) => {
                            thread::spawn(move || {
                                thread::sleep(delay);
                                let head = format!(
                                    "HTTP/1.1 {status} Mock\r\nConnection: close\r\n\
                                     Content-Length: {}\r\n\r\n",
                                    body.len()
                                );
                                let _ = stream.write_all(head.as_bytes());
                                let _ = stream.write_all(&body);
                                drop(stream);
                                drop(guard);
                            });
                        }
                    }
                }
            });
            Self {
                url,
                requests,
                most_open,
            }
        }

        fn requests(&self) -> Vec<Value> {
            lock(&self.requests)
                .iter()
                .map(|(_, body)| body.clone())
                .collect()
        }

        /// When each request for `quorum_hash` arrived.
        fn arrivals(&self, quorum_hash: [u8; 32]) -> Vec<Instant> {
            let hash = hex::encode(quorum_hash);
            lock(&self.requests)
                .iter()
                .filter(|(_, body)| body["quorumHash"] == hash.as_str())
                .map(|(at, _)| *at)
                .collect()
        }

        /// The `height` of each request, in arrival order.
        fn heights(&self) -> Vec<Value> {
            self.requests()
                .iter()
                .map(|body| body["height"].clone())
                .collect()
        }

        fn most_open(&self) -> usize {
            self.most_open.load(AtomicOrdering::SeqCst)
        }
    }

    fn accept(listener: &TcpListener) -> Option<TcpStream> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // An accepted socket inherits non-blocking mode on BSDs.
                    stream
                        .set_nonblocking(false)
                        .expect("make the request blocking");
                    return Some(stream);
                }
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return None,
            }
        }
    }

    /// Read one request and return its JSON body, or nothing if the
    /// connection closed before a request arrived.
    fn read_request(stream: &TcpStream) -> Option<Value> {
        let mut reader = BufReader::new(stream.try_clone().expect("clone the request stream"));
        let mut first = String::new();
        if reader.read_line(&mut first).unwrap_or(0) == 0 {
            return None;
        }
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("read a request line");
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().expect("a content length");
                }
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).expect("read the request body");
        Some(serde_json::from_slice(&body).expect("a JSON request body"))
    }

    /// The URL of a loopback port nothing listens on.
    fn refused_url() -> String {
        let closed = TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", closed.local_addr().expect("address"))
    }

    /// A registered contract replaces a held one of a lower version, and
    /// leaves one of a higher version, which another operation promoted while
    /// the registration waited on its fetch.
    #[test]
    fn should_keep_a_newer_contract_over_a_registered_older_one() {
        use crate::provider::tests::contract_at_version;

        let provider =
            VerifiedHttpContextProvider::new(Network::Testnet, cache_size()).expect("a provider");
        let id = Identifier::from([0x72; 32]);
        let held = |provider: &VerifiedHttpContextProvider| {
            provider
                .get_known_contract(&id)
                .map(|contract| contract.version())
        };
        provider.register_data_contract(Arc::new(contract_at_version([0x72; 32], 2)));
        provider.register_data_contract(Arc::new(contract_at_version([0x72; 32], 3)));
        assert_eq!(held(&provider), Some(3), "a newer one replaces");
        provider.register_data_contract(Arc::new(contract_at_version([0x72; 32], 2)));
        assert_eq!(held(&provider), Some(3), "an older one does not");
    }

    /// A contract added or hydrated replaces a held one of a lower or equal
    /// version, and leaves one of a higher version: an older contract restored
    /// from a saved cache does not undo a promotion.
    #[test]
    fn should_keep_a_newer_contract_over_an_older_one_added_or_hydrated() {
        use crate::provider::tests::contract_at_version;

        let id = Identifier::from([0x74; 32]);
        let held = |provider: &VerifiedHttpContextProvider| {
            provider
                .get_known_contract(&id)
                .map(|contract| contract.version())
        };
        let provider = VerifiedHttpContextProvider::new(Network::Testnet, cache_size())
            .expect("a provider")
            .with_known_contracts(vec![
                contract_at_version([0x74; 32], 3),
                contract_at_version([0x74; 32], 2),
            ]);
        assert_eq!(held(&provider), Some(3), "hydration keeps the newer one");
        provider.add_known_contract(contract_at_version([0x74; 32], 2));
        assert_eq!(
            held(&provider),
            Some(3),
            "an older one added does not replace"
        );
        provider.add_known_contracts(vec![contract_at_version([0x74; 32], 1)]);
        assert_eq!(held(&provider), Some(3), "nor one hydrated");
        provider.add_known_contract(contract_at_version([0x74; 32], 4));
        assert_eq!(held(&provider), Some(4), "a newer one replaces");
        provider.replace_known_contract(contract_at_version([0x74; 32], 1));
        assert_eq!(held(&provider), Some(1), "an explicit replacement replaces");
    }

    fn cache_size() -> NonZeroUsize {
        NonZeroUsize::new(32).expect("non-zero")
    }

    /// Short retry delays; everything else as in production.
    fn quick() -> Timing {
        Timing {
            first_retry: Duration::from_millis(5),
            ..Timing::default()
        }
    }

    fn provider_for(
        f: &Fixture,
        sources: Vec<String>,
        timing: Timing,
    ) -> VerifiedHttpContextProvider {
        starting_from(
            f,
            StartingPoint::Checkpoint(f.checkpoint.clone()),
            sources,
            timing,
        )
    }

    fn starting_from(
        f: &Fixture,
        start: StartingPoint,
        sources: Vec<String>,
        timing: Timing,
    ) -> VerifiedHttpContextProvider {
        VerifiedHttpContextProvider::build(f.network, start, sources, cache_size(), timing)
            .expect("a provider")
    }

    /// The fixture's checkpoint moved to `height`, standing for a state a
    /// proof verified there.
    fn state_at(f: &Fixture, height: u32) -> State {
        let mut state = f.checkpoint.clone();
        state.height = height;
        state.block_hash[..4].copy_from_slice(&height.to_le_bytes());
        state
    }

    async fn fetch(
        provider: &VerifiedHttpContextProvider,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        height: u32,
    ) -> Result<Option<[u8; 48]>, ContextProviderError> {
        provider
            .fetch_quorum_public_key(quorum_type, quorum_hash, height)
            .expect("a Platform quorum is fetched")
            .await
    }

    /// Poll `future` until `done` holds, which must be before it finishes.
    async fn drive_until<F: Future>(mut future: Pin<&mut F>, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "the condition never held");
            tokio::select! {
                _ = future.as_mut() => panic!("finished before the condition held"),
                () = tokio::time::sleep(Duration::from_millis(1)) => {}
            }
        }
    }

    /// Stands in for an earlier proof that opened the quorum at `state`, so
    /// that a fetch above it asks for the tip.
    fn prove_at(provider: &VerifiedHttpContextProvider, f: &Fixture, state: &State) {
        provider
            .inner
            .fetches
            .publish((f.quorum_type, f.quorum_hash), f.key, state)
            .expect("earlier evidence");
    }

    fn unavailable_reason(result: Result<Option<[u8; 48]>, ContextProviderError>) -> String {
        match result {
            Err(ContextProviderError::QuorumSourceUnavailable(reason)) => reason,
            other => panic!("expected an unavailable source, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn should_prove_cache_and_return_keys_from_real_relay_proofs() {
        for network in [Network::Mainnet, Network::Testnet] {
            let f = fixture(network);
            let relay = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
            let provider = provider_for(&f, vec![relay.url.clone()], quick());
            let height = f.target.height;
            assert!(matches!(
                provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, height),
                Err(ContextProviderError::QuorumSourceUnavailable(_))
            ));

            let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
            assert_eq!(key.expect("a proven key"), Some(f.key), "{network:?}");
            assert_eq!(
                provider
                    .get_quorum_public_key(f.quorum_type, f.quorum_hash, height)
                    .expect("cached"),
                f.key
            );
            assert_eq!(provider.cached_quorum_count(), 1);
            assert_eq!(provider.latest_verified_state(), f.target);
            assert_eq!(
                relay.requests(),
                [json!({
                    "checkpoint": rpc_hex(&f.checkpoint.block_hash),
                    "height": height,
                    "quorumHash": hex::encode(f.quorum_hash),
                    "llmqType": f.quorum_type,
                    "nodeCount": 0,
                })]
            );
        }
    }

    /// Persisting the newest verified state as the next checkpoint strands
    /// the next session: that state is the target of the proof Platform's
    /// height needed, and a proof starts from a state strictly below the
    /// height it serves, so the same key at the same height cannot be proven
    /// again and no relay is even asked.
    #[tokio::test]
    async fn should_not_prove_a_key_at_the_height_of_its_only_state() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let provider = starting_from(
            &f,
            StartingPoint::Checkpoint(f.target.clone()),
            vec![relay.url.clone()],
            quick(),
        );

        let result = fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await;

        let reason = unavailable_reason(result);
        assert!(reason.contains("no verified state is below"), "{reason}");
        assert!(relay.requests().is_empty());
    }

    /// The next session starts from the continuation, so it proves the key it
    /// proved last time at the same height, through the relay, from the
    /// anchor below that height; and it keeps the newer states.
    #[tokio::test]
    async fn should_prove_a_key_at_its_height_again_after_resuming() {
        let f = fixture(Network::Testnet);
        let height = f.target.height;
        let first = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let provider = provider_for(&f, vec![first.url.clone()], quick());
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("a proven key"), Some(f.key));
        provider.core_height_verified(f.quorum_type, f.quorum_hash, height);

        let continuation = provider.continuation();
        // A response at the target verified; the checkpoint is the only
        // state below it.
        assert_eq!(
            continuation,
            Continuation {
                anchor: f.checkpoint.clone(),
                states: vec![f.target.clone()],
            }
        );
        let saved = serde_json::to_string(&continuation).expect("serializes");
        let restored: Continuation = serde_json::from_str(&saved).expect("parses");
        assert_eq!(restored, continuation);

        let second = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let resumed = starting_from(
            &f,
            StartingPoint::Continuation(restored),
            vec![second.url.clone()],
            quick(),
        );
        assert_eq!(resumed.continuation(), continuation);
        assert_eq!(resumed.latest_verified_state(), f.target);

        let key = fetch(&resumed, f.quorum_type, f.quorum_hash, height).await;

        assert_eq!(key.expect("proven again"), Some(f.key));
        assert_eq!(
            second.requests(),
            [json!({
                "checkpoint": rpc_hex(&f.checkpoint.block_hash),
                "height": height,
                "quorumHash": hex::encode(f.quorum_hash),
                "llmqType": f.quorum_type,
                "nodeCount": 0,
            })]
        );
    }

    /// A resumed session proves a height below every state it resumed with
    /// from the continuation's anchor, which need not be the checkpoint the
    /// earlier session started from.
    #[tokio::test]
    async fn should_prove_a_height_below_the_resumed_states_from_the_anchor() {
        let f = fixture(Network::Testnet);
        let earlier = earlier_fixture();
        let relay = MockRelay::spawn(vec![reply(200, earlier.bootstrap.clone())]);
        let resumed = starting_from(
            &f,
            StartingPoint::Continuation(Continuation {
                anchor: earlier.checkpoint.clone(),
                states: vec![f.target.clone()],
            }),
            vec![relay.url.clone()],
            quick(),
        );
        assert!(earlier.target.height < f.target.height);

        let key = fetch(
            &resumed,
            f.quorum_type,
            f.quorum_hash,
            earlier.target.height,
        )
        .await;

        assert_eq!(key.expect("proven from the anchor"), Some(f.key));
        assert_eq!(
            relay.requests()[0]["checkpoint"],
            rpc_hex(&earlier.checkpoint.block_hash).as_str()
        );
    }

    /// A resumed session starts a proof from the newest state of the
    /// continuation below the height, not from the anchor, so its proofs stay
    /// as short as the last session's.
    #[tokio::test]
    async fn should_start_proofs_from_the_newest_resumed_state_below_the_height() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![reply(502, Vec::new()), reply(502, Vec::new())]);
        let resumed = starting_from(
            &f,
            StartingPoint::Continuation(Continuation {
                anchor: f.checkpoint.clone(),
                states: vec![f.target.clone()],
            }),
            vec![relay.url.clone()],
            quick(),
        );

        let height = f.target.height + 1;
        let _ = fetch(&resumed, f.quorum_type, f.quorum_hash, height).await;

        let requests = relay.requests();
        assert!(!requests.is_empty());
        assert_eq!(
            requests[0]["checkpoint"],
            rpc_hex(&f.target.block_hash).as_str()
        );
        assert_eq!(requests[0]["height"], height);
    }

    /// A relay may first answer with a valid target above the height asked
    /// for, which is kept as evidence but cannot serve the height, and then
    /// serve the height with a lower target. The anchor stays below the
    /// height of the verified response, whatever was verified above it, so
    /// the next session proves the key at that height again through the
    /// relay.
    #[tokio::test]
    async fn should_prove_a_verified_height_again_after_a_target_above_it_was_verified() {
        let f = fixture(Network::Testnet);
        let height = f.target.height;
        let above = state_at(&f, height + 300);
        let first = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let provider = provider_for(&f, vec![first.url.clone()], quick());
        // Stands in for the relay's first answer: a valid proof whose target
        // is 300 blocks above the height, which opens the quorum there only.
        prove_at(&provider, &f, &above);
        assert!(provider
            .get_quorum_public_key(f.quorum_type, f.quorum_hash, height)
            .is_err());
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("served by the lower target"), Some(f.key));
        assert_eq!(first.heights(), [json!(height)]);
        provider.core_height_verified(f.quorum_type, f.quorum_hash, height);

        let continuation = provider.continuation();
        assert_eq!(
            continuation,
            Continuation {
                anchor: f.checkpoint.clone(),
                states: vec![f.target.clone(), above],
            }
        );

        let saved = serde_json::to_string(&continuation).expect("serializes");
        let restored: Continuation = serde_json::from_str(&saved).expect("parses");
        let second = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let resumed = starting_from(
            &f,
            StartingPoint::Continuation(restored),
            vec![second.url.clone()],
            quick(),
        );
        let key = fetch(&resumed, f.quorum_type, f.quorum_hash, height).await;

        assert_eq!(key.expect("proven again"), Some(f.key));
        assert_eq!(
            second.requests()[0]["checkpoint"],
            rpc_hex(&f.checkpoint.block_hash).as_str()
        );
    }

    /// The anchor and states of `provider`'s continuation, as heights above
    /// `base`.
    fn continuation_heights(provider: &VerifiedHttpContextProvider, base: u32) -> (u32, Vec<u32>) {
        let continuation = provider.continuation();
        (
            continuation.anchor.height - base,
            continuation
                .states
                .iter()
                .map(|state| state.height - base)
                .collect(),
        )
    }

    /// Serve the fixture's key at each of `heights` above `base`, as the SDK
    /// looks it up for a response at that height.
    fn serve_at(provider: &VerifiedHttpContextProvider, f: &Fixture, base: u32, heights: &[u32]) {
        for height in heights {
            let key = provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, base + height);
            assert_eq!(key.expect("served"), f.key, "{height}");
        }
    }

    /// Serve the fixture's key at each of `heights` above `base` and report
    /// each verified, as the SDK does for a response whose signature
    /// verified.
    fn verify_at(provider: &VerifiedHttpContextProvider, f: &Fixture, base: u32, heights: &[u32]) {
        serve_at(provider, f, base, heights);
        for height in heights {
            provider.core_height_verified(f.quorum_type, f.quorum_hash, base + height);
        }
    }

    /// The anchor is the newest kept state strictly below one DKG interval
    /// under the lowest Core height verified, so a key served at that height
    /// from evidence up to one interval below it can be proven again.
    #[test]
    fn should_anchor_one_dkg_interval_below_the_lowest_verified_core_height() {
        let f = fixture(Network::Testnet);
        let base = f.checkpoint.height;
        let continuation_after = |states: &[u32], verified: &[u32]| {
            let provider = provider_for(&f, vec!["https://relay.example".to_string()], quick());
            for height in states {
                prove_at(&provider, &f, &state_at(&f, base + height));
            }
            verify_at(&provider, &f, base, verified);
            continuation_heights(&provider, base)
        };
        let grace = DKG_INTERVAL_BLOCKS;

        // Nothing verified yet: the checkpoint alone.
        assert_eq!(continuation_after(&[], &[]), (0, vec![]));
        // No response verified: the checkpoint anchors, however far the
        // states reach above it.
        assert_eq!(
            continuation_after(&[100, 500, 900], &[]),
            (0, vec![100, 500, 900])
        );
        // States C < L = H - 20 < T = H - 10 and a response verified at H:
        // the key may have been served at H from L alone, its quorum retired
        // before T, so C anchors and L and T are kept. Anchoring below H
        // would anchor on T and drop C and L.
        assert_eq!(
            continuation_after(&[100, 480, 490], &[500]),
            (100, vec![480, 490])
        );
        // A state exactly one interval below the height is not below the
        // margin; one a block lower is.
        assert_eq!(
            continuation_after(&[100, 500 - grace, 490], &[500]),
            (100, vec![500 - grace, 490])
        );
        assert_eq!(
            continuation_after(&[100, 500 - grace - 1, 490], &[500]),
            (500 - grace - 1, vec![490])
        );
        // The states above the anchor follow, lowest first.
        assert_eq!(
            continuation_after(&[100, 500, 900], &[530]),
            (500, vec![900])
        );
        // The lowest height verified counts, whatever order they came in.
        assert_eq!(
            continuation_after(&[100, 500, 900], &[920, 530, 915]),
            (500, vec![900])
        );
        // No state but the checkpoint below the margin: the checkpoint
        // anchors.
        assert_eq!(
            continuation_after(&[100, 500, 900], &[110]),
            (0, vec![100, 500, 900])
        );
        // Of the states kept, below the ones evicted.
        let dense: Vec<u32> = (1..=MAX_RECENT_STATES as u32 + 4).map(|i| i * 10).collect();
        let kept = dense[4..].to_vec();
        let newest = *dense.last().expect("states");
        assert_eq!(
            continuation_after(&dense, &[newest + grace]),
            (newest - 10, vec![newest])
        );
        assert_eq!(continuation_after(&dense, &[kept[0]]), (0, kept));
    }

    /// Serving a key is not progress: the anchor moves only once a response
    /// at a height is reported verified, and then to the newest state
    /// strictly below one DKG interval under the lowest such height.
    #[test]
    fn should_move_the_anchor_only_for_core_heights_reported_verified() {
        let f = fixture(Network::Testnet);
        let base = f.checkpoint.height;
        let provider = provider_for(&f, vec!["https://relay.example".to_string()], quick());
        for height in [100, 500, 900] {
            prove_at(&provider, &f, &state_at(&f, base + height));
        }

        let verified = |height: u32| {
            provider.core_height_verified(f.quorum_type, f.quorum_hash, base + height);
        };
        serve_at(&provider, &f, base, &[530, 920]);
        assert_eq!(
            continuation_heights(&provider, base),
            (0, vec![100, 500, 900])
        );

        verified(920);
        assert_eq!(continuation_heights(&provider, base), (500, vec![900]));
        verified(530);
        assert_eq!(continuation_heights(&provider, base), (500, vec![900]));
        verified(510);
        assert_eq!(continuation_heights(&provider, base), (100, vec![500, 900]));
        // A higher height verified later never moves it back up.
        verified(915);
        assert_eq!(continuation_heights(&provider, base), (100, vec![500, 900]));
    }

    /// From a checkpoint `C` below a state at `H`, with Platform at `H`, a
    /// forged response names `H + 1`. Asked for `H + 1`, the relay answers
    /// with a proof to `H`, which ends below it; asked for the lower target,
    /// it answers with the same proof, which serves `H + 1` within the
    /// grace. The key is fetched and then looked up for `H + 1`. The forged
    /// response then fails verification, so nothing is reported verified
    /// (that the verifier reports only verified heights is tested in
    /// `drive-proof-verifier`). The continuation keeps `C` as the anchor,
    /// and after a restore the honest response at `H` is proven through the
    /// relay from `C`. Anchoring on the heights served would have anchored
    /// on `H` and dropped `C`, and no proof could have served `H` until
    /// Platform passed it.
    #[tokio::test]
    async fn should_keep_the_anchor_below_platform_when_a_forged_height_fails_verification() {
        let f = fixture(Network::Testnet);
        let platform = f.target.height;
        let forged = platform + 1;
        let first = MockRelay::spawn(vec![
            reply(200, f.bootstrap.clone()),
            reply(200, f.bootstrap.clone()),
        ]);
        let provider = provider_for(&f, vec![first.url.clone()], quick());

        let key = fetch(&provider, f.quorum_type, f.quorum_hash, forged).await;
        assert_eq!(key.expect("served within the grace"), Some(f.key));
        assert_eq!(
            first.heights(),
            [json!(forged), json!(forged - DKG_INTERVAL_BLOCKS)]
        );
        let cached = provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, forged);
        assert_eq!(cached.expect("served from the cache"), f.key);
        assert_eq!(provider.latest_verified_state(), f.target);

        let continuation = provider.continuation();
        assert_eq!(
            continuation,
            Continuation {
                anchor: f.checkpoint.clone(),
                states: vec![f.target.clone()],
            }
        );

        let saved = serde_json::to_string(&continuation).expect("serializes");
        let restored: Continuation = serde_json::from_str(&saved).expect("parses");
        let second = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let resumed = starting_from(
            &f,
            StartingPoint::Continuation(restored),
            vec![second.url.clone()],
            quick(),
        );
        let key = fetch(&resumed, f.quorum_type, f.quorum_hash, platform).await;

        assert_eq!(key.expect("proven from the anchor"), Some(f.key));
        assert_eq!(
            second.requests()[0]["checkpoint"],
            rpc_hex(&f.checkpoint.block_hash).as_str()
        );
    }

    /// A resumed session keeps the anchor it started from until a response
    /// verifies, then moves it up to below one DKG interval under the lowest
    /// height verified.
    #[test]
    fn should_advance_the_anchor_of_a_resumed_session_past_the_one_it_started_from() {
        let f = fixture(Network::Testnet);
        let base = f.checkpoint.height;
        let sources = || vec!["https://relay.example".to_string()];
        let first = provider_for(&f, sources(), quick());
        for height in [100, 500, 900] {
            prove_at(&first, &f, &state_at(&f, base + height));
        }
        verify_at(&first, &f, base, &[530]);
        let continuation = first.continuation();
        assert_eq!(continuation_heights(&first, base), (500, vec![900]));

        let resumed = starting_from(
            &f,
            StartingPoint::Continuation(continuation.clone()),
            sources(),
            quick(),
        );
        assert_eq!(resumed.continuation(), continuation);
        for height in [1000, 1300] {
            prove_at(&resumed, &f, &state_at(&f, base + height));
        }
        serve_at(&resumed, &f, base, &[1250, 1310]);
        assert_eq!(
            continuation_heights(&resumed, base),
            (500, vec![900, 1000, 1300])
        );
        resumed.core_height_verified(f.quorum_type, f.quorum_hash, base + 1310);
        resumed.core_height_verified(f.quorum_type, f.quorum_hash, base + 1250);

        assert_eq!(continuation_heights(&resumed, base), (1000, vec![1300]));
    }

    /// Only a height verified with a key this provider's cache serves for
    /// it counts: a notification for another provider's quorum, or for a
    /// height the cached key does not serve, leaves the anchor alone.
    #[test]
    fn should_count_only_heights_its_own_cache_serves_the_quorum_for() {
        let f = fixture(Network::Testnet);
        let base = f.checkpoint.height;
        let provider = provider_for(&f, vec!["https://relay.example".to_string()], quick());
        for height in [100, 500, 900] {
            prove_at(&provider, &f, &state_at(&f, base + height));
        }
        let last_served = 900 + DKG_INTERVAL_BLOCKS;

        provider.core_height_verified(f.quorum_type, [0xee; 32], base + 530);
        provider.core_height_verified(f.quorum_type + 1, f.quorum_hash, base + 530);
        provider.core_height_verified(f.quorum_type, f.quorum_hash, base + last_served + 1);
        assert_eq!(
            continuation_heights(&provider, base),
            (0, vec![100, 500, 900])
        );

        provider.core_height_verified(f.quorum_type, f.quorum_hash, base + last_served);
        assert_eq!(continuation_heights(&provider, base), (500, vec![900]));
        provider.core_height_verified(f.quorum_type, f.quorum_hash, base + 510);
        assert_eq!(continuation_heights(&provider, base), (100, vec![500, 900]));
    }

    /// Kept states C < L = H - 20 < T = H - 10, with the key of quorum Q
    /// proven at L only (a real proof from C) and T verified for another
    /// quorum after Q retired. A response at H verifies with Q's key, served
    /// within one DKG interval of L. After a restore Q is proven again at H
    /// through the relay: asked from T, the relay answers that Q is not in
    /// the target root, as for a retired quorum; asked for a target one
    /// interval below H, from C, it answers with the real proof to L.
    /// Anchoring strictly below H would have anchored on T and dropped C and
    /// L, and the restored session could not reach Q at all.
    #[tokio::test]
    async fn should_prove_a_key_served_within_the_grace_again_after_resuming() {
        let f = fixture(Network::Testnet);
        let low = f.target.clone();
        let height = low.height + 20;
        let later = state_at(&f, low.height + 10);
        let retired = || reply(502, b"Requested quorum is not in the target root".to_vec());
        let first = MockRelay::spawn(vec![retired(), reply(200, f.bootstrap.clone())]);
        let provider = provider_for(&f, vec![first.url.clone()], quick());
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("proven at L"), Some(f.key));
        // Stands in for a proof of another quorum, to T, after Q retired.
        provider
            .inner
            .fetches
            .publish((f.quorum_type, [0xee; 32]), [0xee; 48], &later)
            .expect("another quorum's evidence");
        let served = provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, height);
        assert_eq!(served.expect("served from L within the grace"), f.key);
        provider.core_height_verified(f.quorum_type, f.quorum_hash, height);

        let continuation = provider.continuation();
        assert_eq!(
            continuation,
            Continuation {
                anchor: f.checkpoint.clone(),
                states: vec![low, later.clone()],
            }
        );

        let saved = serde_json::to_string(&continuation).expect("serializes");
        let restored: Continuation = serde_json::from_str(&saved).expect("parses");
        let second = MockRelay::spawn(vec![retired(), reply(200, f.bootstrap.clone())]);
        let resumed = starting_from(
            &f,
            StartingPoint::Continuation(restored),
            vec![second.url.clone()],
            quick(),
        );
        let key = fetch(&resumed, f.quorum_type, f.quorum_hash, height).await;

        assert_eq!(key.expect("proven again from C"), Some(f.key));
        let requests = second.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0]["checkpoint"],
            rpc_hex(&later.block_hash).as_str()
        );
        assert_eq!(requests[0]["height"], height);
        assert_eq!(
            requests[1]["checkpoint"],
            rpc_hex(&f.checkpoint.block_hash).as_str()
        );
        assert_eq!(requests[1]["height"], height - DKG_INTERVAL_BLOCKS);
    }

    /// `f` with its checkpoint relabelled to `height`, in the checkpoint and
    /// in the proof's anchor. Of a proof without links the anchor's height
    /// only bounds the target from below, and a checkpoint's height is
    /// trusted, not proven, so the proof still verifies from it.
    fn checkpoint_relabelled(mut f: Fixture, height: u32) -> Fixture {
        let at = f
            .bootstrap
            .windows(PROOF_MAGIC.len())
            .position(|window| window == PROOF_MAGIC)
            .expect("a proof chain")
            + PROOF_MAGIC.len()
            + 1;
        let old = f.checkpoint.height.to_le_bytes();
        assert_eq!(f.bootstrap[at..at + 4], old, "the anchor's height");
        f.bootstrap[at..at + 4].copy_from_slice(&height.to_le_bytes());
        f.checkpoint.height = height;
        bootstrap::verify(&f.bootstrap, &f.checkpoint, 0).expect("verifies from it");
        f
    }

    /// A custom checkpoint C = H - 23, inside the grace of a response at H.
    /// Q is proven at L = H - 20 from C through the lower ask, clipped to
    /// C + 1, a real proof without links; T = H - 10 is verified for another
    /// quorum after Q retired, and the response at H verifies. After a
    /// restore no state is below H - 24, so the lower ask goes from C, the
    /// oldest state below H, and reaches Q again. Going from the newest
    /// state below H, it would have asked from T for T + 1, after Q
    /// retired, and never reached Q.
    #[tokio::test]
    async fn should_prove_a_key_again_from_a_recent_checkpoint_after_resuming() {
        let real = earlier_fixture();
        let low = real.target.clone();
        let f = checkpoint_relabelled(real, low.height - 3);
        let checkpoint = f.checkpoint.height;
        let height = checkpoint + 23;
        assert_eq!(low.height, height - 20);
        let later = state_at(&f, height - 10);
        let retired = || reply(502, b"Requested quorum is not in the target root".to_vec());
        let first = MockRelay::spawn(vec![retired(), reply(200, f.bootstrap.clone())]);
        let provider = provider_for(&f, vec![first.url.clone()], quick());
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("proven at L"), Some(f.key));
        assert_eq!(first.heights(), [json!(height), json!(checkpoint + 1)]);
        // Stands in for a proof of another quorum, to T, after Q retired.
        provider
            .inner
            .fetches
            .publish((f.quorum_type, [0xee; 32]), [0xee; 48], &later)
            .expect("another quorum's evidence");
        let served = provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, height);
        assert_eq!(served.expect("served from L within the grace"), f.key);
        provider.core_height_verified(f.quorum_type, f.quorum_hash, height);

        let continuation = provider.continuation();
        assert_eq!(
            continuation,
            Continuation {
                anchor: f.checkpoint.clone(),
                states: vec![low, later.clone()],
            }
        );

        let saved = serde_json::to_string(&continuation).expect("serializes");
        let restored: Continuation = serde_json::from_str(&saved).expect("parses");
        let second = MockRelay::spawn(vec![retired(), reply(200, f.bootstrap.clone())]);
        let resumed = starting_from(
            &f,
            StartingPoint::Continuation(restored),
            vec![second.url.clone()],
            quick(),
        );
        let key = fetch(&resumed, f.quorum_type, f.quorum_hash, height).await;

        let requests = second.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0]["checkpoint"],
            rpc_hex(&later.block_hash).as_str()
        );
        assert_eq!(requests[0]["height"], height);
        assert_eq!(
            requests[1]["checkpoint"],
            rpc_hex(&f.checkpoint.block_hash).as_str()
        );
        assert_eq!(requests[1]["height"], checkpoint + 1);
        assert_eq!(key.expect("proven again from C"), Some(f.key));
    }

    #[test]
    fn should_refuse_a_continuation_it_cannot_start_from() {
        let f = fixture(Network::Testnet);
        let resume = |anchor: State, states: Vec<State>| {
            VerifiedHttpContextProvider::with_options(
                Network::Testnet,
                VerifiedProviderOptions {
                    start: Some(StartingPoint::Continuation(Continuation { anchor, states })),
                    sources: Some(vec!["https://relay.example".to_string()]),
                    cache_size: None,
                },
            )
        };
        let base = f.checkpoint.height;
        let mainnet = fixture(Network::Mainnet).target;
        let mut empty = state_at(&f, base + 20);
        empty.quorum_root = [0; 32];
        for (anchor, states, why) in [
            (mainnet.clone(), vec![], "an anchor for another network"),
            (
                f.checkpoint.clone(),
                vec![mainnet],
                "a state for another network",
            ),
            (
                f.checkpoint.clone(),
                vec![state_at(&f, base - 1)],
                "a state below the anchor",
            ),
            (
                f.checkpoint.clone(),
                vec![f.checkpoint.clone()],
                "a state at the anchor",
            ),
            (
                f.checkpoint.clone(),
                vec![state_at(&f, base + 10), state_at(&f, base + 10)],
                "two states at one height",
            ),
            (
                f.checkpoint.clone(),
                vec![state_at(&f, base + 20), state_at(&f, base + 10)],
                "states out of order",
            ),
            (f.checkpoint.clone(), vec![empty], "an invalid state"),
        ] {
            assert!(
                matches!(
                    resume(anchor, states),
                    Err(VerifiedContextProviderError::InvalidCheckpoint(_))
                ),
                "{why}"
            );
        }

        // Only the newest states a provider keeps are taken.
        let many = (1..=MAX_RECENT_STATES as u32 + 4)
            .map(|step| state_at(&f, base + step * 10))
            .collect();
        let resumed = resume(f.checkpoint.clone(), many).expect("resumes");
        let kept: Vec<_> = resumed
            .inner
            .fetches
            .states()
            .iter()
            .map(|state| state.height - base)
            .collect();
        assert_eq!(kept.len(), MAX_RECENT_STATES + 1);
        assert_eq!(kept[0], 0);
        assert_eq!(kept[1], 50);
        assert_eq!(
            *kept.last().expect("states"),
            (MAX_RECENT_STATES as u32 + 4) * 10
        );
    }

    #[test]
    fn should_take_defaults_for_the_options_it_is_not_given() {
        let provider =
            VerifiedHttpContextProvider::with_options(Network::Testnet, Default::default())
                .expect("a testnet provider from defaults alone");
        assert_eq!(
            *provider.checkpoint(),
            VerifiedHttpContextProvider::embedded_checkpoint(Network::Testnet).expect("embedded")
        );
        assert_eq!(
            provider.sources()[0].as_str(),
            "https://quorums.testnet.networks.dash.org/"
        );
        assert_eq!(DEFAULT_QUORUM_KEY_CACHE_SIZE.get(), 32);
        assert_eq!(ContextProvider::network(&provider), Some(Network::Testnet));
        assert!(provider.requires_proofs());

        let f = fixture(Network::Testnet);
        let overridden = VerifiedHttpContextProvider::with_options(
            Network::Testnet,
            VerifiedProviderOptions {
                start: Some(StartingPoint::Checkpoint(f.checkpoint.clone())),
                sources: Some(vec!["https://relay.example".to_string()]),
                cache_size: None,
            },
        )
        .expect("overrides");
        assert_eq!(*overridden.checkpoint(), f.checkpoint);
        assert_eq!(overridden.sources()[0].as_str(), "https://relay.example/");
        assert!(matches!(
            VerifiedHttpContextProvider::with_options(
                Network::Testnet,
                VerifiedProviderOptions {
                    cache_size: NonZeroUsize::new(23),
                    ..Default::default()
                },
            ),
            Err(VerifiedContextProviderError::CacheTooSmall { .. })
        ));
    }

    #[test]
    fn should_open_the_mainnet_platform_quorum_named_in_rpc_order() {
        let f = fixture(Network::Mainnet);
        assert_eq!(f.quorum_type, 4);
        assert_eq!(
            hex::encode(f.quorum_hash),
            "000000000000001e3234155b7645fdd5af10c59bd1507ee6d75ded0ae4eab979"
        );
        assert_eq!(fixture(Network::Testnet).quorum_type, 6);
    }

    #[tokio::test]
    async fn should_serve_a_height_up_to_one_dkg_interval_above_the_highest_target() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![
            reply(200, f.bootstrap.clone()),
            reply(500, b"later".to_vec()),
        ]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let proven = f.target.height;
        fetch(&provider, f.quorum_type, f.quorum_hash, proven)
            .await
            .expect("proven");

        let last = proven + DKG_INTERVAL_BLOCKS;
        for height in [proven, proven + 1, last] {
            let cached = provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, height);
            assert_eq!(cached.expect("within the grace"), f.key, "{height}");
        }
        assert!(matches!(
            provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, last + 1),
            Err(ContextProviderError::QuorumSourceUnavailable(_))
        ));

        // Past the grace any target one interval below the height serves it,
        // so the relay is asked for its tip, from the verified target.
        let reason =
            unavailable_reason(fetch(&provider, f.quorum_type, f.quorum_hash, last + 1).await);
        assert!(reason.contains("HTTP 500: later"), "{reason}");
        let requests = relay.requests();
        assert_eq!(requests[1]["checkpoint"], rpc_hex(&f.target.block_hash));
        assert_eq!(requests[1]["height"], 0);
        assert!(
            provider
                .get_quorum_public_key(f.quorum_type, f.quorum_hash, proven)
                .is_ok(),
            "a failed proof does not take back an earlier one"
        );
    }

    #[tokio::test]
    async fn should_never_serve_a_height_below_the_lowest_target() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let lo = f.target.height;
        fetch(&provider, f.quorum_type, f.quorum_hash, lo)
            .await
            .expect("proven");
        assert_eq!(provider.cached_quorum_count(), 1);
        for height in [0, f.checkpoint.height, lo - 1] {
            assert!(
                matches!(
                    provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, height),
                    Err(ContextProviderError::QuorumSourceUnavailable(_))
                ),
                "{height}"
            );
        }
    }

    #[tokio::test]
    async fn should_serve_heights_from_the_lower_of_two_real_targets_to_a_grace_past_the_higher() {
        let f = fixture(Network::Testnet);
        let earlier = earlier_fixture();
        assert_eq!(
            (earlier.quorum_type, earlier.quorum_hash, earlier.key),
            (f.quorum_type, f.quorum_hash, f.key)
        );
        let (lo, hi) = (earlier.target.height, f.target.height);
        assert_eq!(hi - lo, 2);
        let relay = MockRelay::spawn(vec![
            reply(200, f.bootstrap.clone()),
            reply(200, earlier.bootstrap.clone()),
            reply(502, Vec::new()),
        ]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, hi).await;
        assert_eq!(key.expect("proven at its target"), Some(f.key));
        // The state the earlier proof starts from, as if another quorum's
        // proof had verified it. Both fixtures come from one chain.
        provider
            .inner
            .fetches
            .publish((f.quorum_type, [0xaa; 32]), [2; 48], &earlier.checkpoint)
            .expect("another quorum's proof");

        // Below the proven height only a target at or below it serves it, so
        // it is asked for from a state below it.
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, lo).await;
        assert_eq!(key.expect("proven by the lower target"), Some(f.key));
        let requests = relay.requests();
        assert_eq!(
            requests[1]["checkpoint"],
            rpc_hex(&earlier.checkpoint.block_hash)
        );
        assert_eq!(requests[1]["height"], lo);

        // Served at every height between the targets, none asked for, and up
        // to one DKG interval past the higher one.
        let last = hi + DKG_INTERVAL_BLOCKS;
        for height in lo..=last {
            let cached = provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, height);
            assert_eq!(cached.expect("served"), f.key, "{height}");
        }
        for height in [lo - 1, last + 1] {
            assert!(
                provider
                    .get_quorum_public_key(f.quorum_type, f.quorum_hash, height)
                    .is_err(),
                "{height}"
            );
        }
        // Past the grace the relay is asked for its tip.
        unavailable_reason(fetch(&provider, f.quorum_type, f.quorum_hash, last + 1).await);
        let requests = relay.requests();
        assert_eq!(requests[2]["checkpoint"], rpc_hex(&f.target.block_hash));
        assert_eq!(requests[2]["height"], 0);
    }

    #[tokio::test]
    async fn should_not_serve_a_height_below_a_later_target_and_ask_that_source_lower() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![
            reply(200, f.bootstrap.clone()),
            reply(502, Vec::new()),
        ]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        // The relay answers with a target two blocks above the height.
        let height = f.target.height - 2;
        let reason =
            unavailable_reason(fetch(&provider, f.quorum_type, f.quorum_hash, height).await);
        assert!(reason.contains(&format!("not for {height}")), "{reason}");
        assert_eq!(
            relay.heights(),
            [json!(height), json!(height - DKG_INTERVAL_BLOCKS)]
        );
        assert!(provider
            .get_quorum_public_key(f.quorum_type, f.quorum_hash, height)
            .is_err());
        // The later target is kept as evidence, for its own height.
        assert_eq!(
            provider
                .get_quorum_public_key(f.quorum_type, f.quorum_hash, f.target.height)
                .expect("proven at the target"),
            f.key
        );
        assert_eq!(provider.latest_verified_state(), f.target);
    }

    #[tokio::test]
    async fn should_serve_a_height_above_earlier_evidence_from_a_tip_proof_and_nothing_below_it() {
        let f = fixture(Network::Testnet);
        let tip = earlier_fixture();
        let relay = MockRelay::spawn(vec![reply(200, tip.bootstrap.clone())]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let (lo, hi) = (tip.checkpoint.height, tip.target.height);
        prove_at(&provider, &f, &tip.checkpoint);
        let height = hi - 10;
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("served with the tip"), Some(f.key));
        assert_eq!(relay.heights(), [json!(0)]);
        assert_eq!(
            relay.requests()[0]["checkpoint"],
            rpc_hex(&tip.checkpoint.block_hash)
        );
        let served = |height: u32| {
            provider
                .get_quorum_public_key(f.quorum_type, f.quorum_hash, height)
                .is_ok()
        };
        let last = hi + DKG_INTERVAL_BLOCKS;
        assert!(served(lo) && served(hi) && served(last));
        assert!(!served(lo - 1) && !served(last + 1));
    }

    #[tokio::test]
    async fn should_send_one_request_for_concurrent_fetches_of_a_quorum() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let fetches =
            (0..16).map(|_| fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height));
        for key in join_all(fetches).await {
            assert_eq!(key.expect("a proven key"), Some(f.key));
        }
        assert_eq!(relay.requests().len(), 1);
    }

    #[tokio::test]
    async fn should_give_up_on_a_relay_that_hangs_before_the_deadline() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![Answer::Hang(Duration::from_secs(5))]);
        let timing = Timing {
            deadline: Duration::from_millis(800),
            request_timeout: Duration::from_millis(400),
            ..quick()
        };
        let provider = provider_for(&f, vec![relay.url.clone()], timing);
        let started = Instant::now();
        let reason = unavailable_reason(
            fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
        );
        assert!(started.elapsed() < Duration::from_secs(5), "{reason}");
        assert!(reason.contains(&relay.url), "names the source: {reason}");
        assert_eq!(provider.cached_quorum_count(), 0);
    }

    #[tokio::test]
    async fn should_cool_down_a_refused_quorum_and_a_failing_source() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![reply(403, b"forbidden".to_vec())]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let reason = unavailable_reason(
            fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
        );
        assert!(reason.contains("HTTP 403: forbidden"), "{reason}");

        let again = unavailable_reason(
            fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
        );
        assert!(again.contains("retry in 5 s"), "{again}");
        let other =
            unavailable_reason(fetch(&provider, f.quorum_type, [0x11; 32], f.target.height).await);
        assert!(other.contains("cooling down"), "{other}");
        assert_eq!(relay.requests().len(), 1, "cooling down sends nothing");
    }

    #[tokio::test]
    async fn should_report_a_refused_connection_as_an_unavailable_source() {
        let f = fixture(Network::Testnet);
        let provider = provider_for(&f, vec![refused_url()], quick());
        let started = Instant::now();
        unavailable_reason(fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn should_ask_just_below_the_height_after_a_bad_gateway() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![
            reply(502, b"Requested quorum is not in the target root".to_vec()),
            reply(200, f.bootstrap.clone()),
        ]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        // The lower ask's target is below the height and serves it alone.
        let height = f.target.height + 10;
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("a proven key"), Some(f.key));
        let heights = relay.heights();
        assert_eq!(
            heights,
            [json!(height), json!(height - DKG_INTERVAL_BLOCKS)]
        );
    }

    #[tokio::test]
    async fn should_ask_one_interval_below_the_height_after_the_tip_gives_a_bad_gateway() {
        let f = fixture(Network::Testnet);
        let earlier = earlier_fixture();
        let relay = MockRelay::spawn(vec![
            reply(502, b"busy elsewhere".to_vec()),
            reply(200, earlier.bootstrap.clone()),
        ]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        prove_at(&provider, &f, &earlier.checkpoint);
        // As on the block where Drive still signs with a quorum Core has just
        // retired: only a target below the height can open it.
        let height = earlier.target.height + 10;
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("a proven key"), Some(f.key));
        let lower = height - DKG_INTERVAL_BLOCKS;
        assert_eq!(relay.heights(), [json!(0), json!(lower)]);
    }

    #[tokio::test]
    async fn should_ask_below_the_height_within_the_budget_of_every_supported_source() {
        let f = fixture(Network::Testnet);
        let height = f.target.height + 10;
        let lower = height - DKG_INTERVAL_BLOCKS;
        // Each relay alone proves the quorum: its Core refuses the height,
        // as on the block where Drive still signs with a just retired quorum,
        // and answers the lower ask.
        let relays: Vec<_> = (0..MAX_SOURCES)
            .map(|_| {
                let bootstrap = f.bootstrap.clone();
                MockRelay::serve(2, move |request| {
                    Some(if request["height"] == json!(lower) {
                        reply(200, bootstrap.clone())
                    } else {
                        reply(502, b"Requested quorum is not in the target root".to_vec())
                    })
                })
            })
            .collect();
        let sources = relays.iter().map(|relay| relay.url.clone()).collect();
        let provider = provider_for(&f, sources, quick());
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("a proven key"), Some(f.key));
        let heights: Vec<_> = relays.iter().flat_map(MockRelay::heights).collect();
        assert_eq!(heights.len(), MAX_SOURCES, "{heights:?}");
        assert_eq!(
            heights
                .iter()
                .filter(|asked| **asked == json!(lower))
                .count(),
            1,
            "{heights:?}"
        );
    }

    #[tokio::test]
    async fn should_not_let_a_bogus_height_hold_back_an_honest_one() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![
            reply(502, b"height beyond the tip".to_vec()),
            reply(200, f.bootstrap.clone()),
            reply(200, f.bootstrap.clone()),
        ]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let bogus = i32::MAX as u32;
        let reason =
            unavailable_reason(fetch(&provider, f.quorum_type, f.quorum_hash, bogus).await);
        assert!(reason.contains("proof ends below core height"), "{reason}");

        // Neither the quorum nor the relay cools down for the bogus height.
        let honest = f.target.height;
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, honest).await;
        assert_eq!(key.expect("the honest height is proven"), Some(f.key));
        let heights = relay.heights();
        let lower = bogus - DKG_INTERVAL_BLOCKS;
        assert_eq!(heights, [json!(bogus), json!(lower), json!(honest)]);
    }

    #[tokio::test]
    async fn should_prove_again_for_a_joined_height_the_lower_fetch_did_not_cover() {
        let f = fixture(Network::Testnet);
        let bootstrap = f.bootstrap.clone();
        let mut answered = 0;
        let relay = MockRelay::serve(3, move |_| {
            answered += 1;
            Some(if answered == 1 {
                Answer::Late(Duration::from_millis(500), 200, bootstrap.clone())
            } else {
                reply(200, bootstrap.clone())
            })
        });
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let lower = f.target.height;
        // Just past what the lower fetch's target serves.
        let higher = lower + DKG_INTERVAL_BLOCKS + 1;
        let first = fetch(&provider, f.quorum_type, f.quorum_hash, lower);
        let second = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            fetch(&provider, f.quorum_type, f.quorum_hash, higher).await
        };
        let (first, second) = futures::join!(first, second);
        assert_eq!(first.expect("the lower height is proven"), Some(f.key));
        // The higher caller waited for the lower fetch instead of asking at
        // once, then asked for the tip from the target that fetch verified.
        // The fixture starts from the checkpoint, so its own fetch fails; it
        // does not fail for having joined.
        let heights = relay.heights();
        assert_eq!(heights[..2], [json!(lower), json!(0)], "{heights:?}");
        assert_eq!(
            relay.requests()[1]["checkpoint"],
            rpc_hex(&f.target.block_hash)
        );
        assert_eq!(
            relay.most_open(),
            1,
            "the higher caller did not ask at once"
        );
        let reason = unavailable_reason(second);
        assert!(
            reason.contains(&format!("for core height {higher}")),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn should_prove_a_higher_height_after_the_lower_fetch_it_joined_fails() {
        let f = fixture(Network::Testnet);
        let height = f.target.height;
        let lower = height - 100;
        let bootstrap = f.bootstrap.clone();
        let relay = MockRelay::serve(3, move |request| {
            Some(if request["height"] == height {
                reply(200, bootstrap.clone())
            } else {
                // The relay cannot serve the lower height, for it or the tip.
                Answer::Late(Duration::from_millis(300), 502, Vec::new())
            })
        });
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let first = fetch(&provider, f.quorum_type, f.quorum_hash, lower);
        let second = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            fetch(&provider, f.quorum_type, f.quorum_hash, height).await
        };
        let (first, second) = futures::join!(first, second);
        unavailable_reason(first);
        assert_eq!(
            second.expect("the higher height proves itself"),
            Some(f.key)
        );
        let heights = relay.heights();
        let lowest = lower - DKG_INTERVAL_BLOCKS;
        assert_eq!(
            heights,
            [json!(lower), json!(lowest), json!(height)],
            "{heights:?}"
        );
    }

    #[tokio::test]
    async fn should_ask_for_its_own_height_after_a_joined_higher_fetch_does_not_serve_it() {
        let f = fixture(Network::Testnet);
        let bootstrap = f.bootstrap.clone();
        let mut answered = 0;
        let relay = MockRelay::serve(3, move |_| {
            answered += 1;
            Some(match answered {
                1 => Answer::Late(Duration::from_millis(500), 200, bootstrap.clone()),
                2 => reply(200, bootstrap.clone()),
                _ => reply(502, Vec::new()),
            })
        });
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let higher = f.target.height;
        let lower = higher - 2;
        let first = fetch(&provider, f.quorum_type, f.quorum_hash, higher);
        let second = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            fetch(&provider, f.quorum_type, f.quorum_hash, lower).await
        };
        let (first, second) = futures::join!(first, second);
        assert_eq!(first.expect("the higher height is proven"), Some(f.key));
        // The lower caller waited for the higher fetch, whose target is above
        // its height, then asked for its own height and just below.
        let reason = unavailable_reason(second);
        assert!(
            reason.contains(&format!("for core height {lower}")),
            "{reason}"
        );
        let lowest = lower - DKG_INTERVAL_BLOCKS;
        assert_eq!(
            relay.heights(),
            [json!(higher), json!(lower), json!(lowest)]
        );
        assert_eq!(relay.most_open(), 1, "the lower caller did not ask at once");
        assert!(provider
            .get_quorum_public_key(f.quorum_type, f.quorum_hash, lower)
            .is_err());
    }

    #[tokio::test]
    async fn should_give_a_caller_one_deadline_across_the_fetches_it_waits_on() {
        let f = fixture(Network::Testnet);
        let bootstrap = f.bootstrap.clone();
        let mut answered = 0;
        let relay = MockRelay::serve(2, move |_| {
            answered += 1;
            Some(if answered == 1 {
                Answer::Late(Duration::from_millis(1500), 200, bootstrap.clone())
            } else {
                Answer::Hang(Duration::from_secs(20))
            })
        });
        let timing = Timing {
            deadline: Duration::from_secs(2),
            request_timeout: Duration::from_secs(2),
            ..quick()
        };
        let provider = provider_for(&f, vec![relay.url.clone()], timing);
        let lower = f.target.height;
        let first = fetch(&provider, f.quorum_type, f.quorum_hash, lower);
        let started = Instant::now();
        let higher = lower + DKG_INTERVAL_BLOCKS + 1;
        let second = fetch(&provider, f.quorum_type, f.quorum_hash, higher);
        let (first, second) = futures::join!(first, second);
        assert!(first.is_ok());
        // The lower fetch took 1.5 s; the caller's own fetch gets only what
        // is left of its 2 s, not another 2 s.
        let reason = unavailable_reason(second);
        assert!(reason.contains("not proven within"), "{reason}");
        assert!(started.elapsed() < Duration::from_secs(3), "{reason}");
    }

    #[tokio::test]
    async fn should_prove_an_honest_height_while_a_bogus_one_is_in_flight() {
        let f = fixture(Network::Testnet);
        let bogus = i32::MAX as u32;
        let bootstrap = f.bootstrap.clone();
        let relay = MockRelay::serve(2, move |request| {
            Some(if request["height"] == bogus {
                Answer::Hang(Duration::from_secs(20))
            } else {
                reply(200, bootstrap.clone())
            })
        });
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let stuck = provider
            .fetch_quorum_public_key(f.quorum_type, f.quorum_hash, bogus)
            .expect("a Platform quorum is fetched");
        let stuck = tokio::spawn(stuck);
        let asked = Instant::now();
        while relay.requests().is_empty() && asked.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(relay.heights(), [json!(bogus)]);

        let key = fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await;
        assert_eq!(key.expect("the honest height is proven"), Some(f.key));
        assert!(!stuck.is_finished(), "the bogus fetch is still waiting");
        stuck.abort();
    }

    #[tokio::test]
    async fn should_release_the_provider_when_every_caller_of_a_pending_fetch_leaves() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![Answer::Hang(Duration::from_secs(20))]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let inner = Arc::downgrade(&provider.inner);
        let fetches = Arc::downgrade(&provider.inner.fetches);
        let mut pending = provider
            .fetch_quorum_public_key(f.quorum_type, f.quorum_hash, f.target.height)
            .expect("a Platform quorum is fetched");
        let asked = Instant::now();
        while relay.requests().is_empty() && asked.elapsed() < Duration::from_secs(10) {
            let polled = tokio::time::timeout(Duration::from_millis(20), &mut pending).await;
            assert!(polled.is_err(), "the relay hangs");
        }
        assert_eq!(relay.requests().len(), 1, "the request is in flight");

        drop(pending);
        drop(provider);
        assert!(fetches.upgrade().is_none(), "the fetch state is released");
        assert!(inner.upgrade().is_none(), "the provider is released");
    }

    #[tokio::test]
    async fn should_stop_asking_relays_that_cannot_serve_a_fake_quorum() {
        let f = fixture(Network::Testnet);
        let gateway = || (0..6).map(|_| reply(502, Vec::new())).collect::<Vec<_>>();
        let relays = [MockRelay::spawn(gateway()), MockRelay::spawn(gateway())];
        let sources = relays.iter().map(|relay| relay.url.clone()).collect();
        let provider = provider_for(&f, sources, quick());
        let started = Instant::now();
        let reason =
            unavailable_reason(fetch(&provider, f.quorum_type, [0x11; 32], f.target.height).await);
        assert!(reason.contains("not asked again"), "{reason}");
        assert!(started.elapsed() < Duration::from_secs(20), "{reason}");
        let lower = f.target.height - DKG_INTERVAL_BLOCKS;
        for relay in &relays {
            let heights = relay.heights();
            assert_eq!(heights, [json!(f.target.height), json!(lower)], "{reason}");
        }
    }

    #[tokio::test]
    async fn should_hedge_to_another_source_while_one_hangs() {
        let f = fixture(Network::Testnet);
        let hung = MockRelay::spawn(vec![Answer::Hang(Duration::from_secs(20))]);
        let answering = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let timing = Timing {
            hedge_after: Duration::from_millis(200),
            ..quick()
        };
        let sources = vec![hung.url.clone(), answering.url.clone()];
        let provider = provider_for(&f, sources, timing);
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await;
        assert_eq!(key.expect("the second source proves it"), Some(f.key));
        assert_eq!(hung.requests().len(), 1);
        assert_eq!(answering.requests().len(), 1);
    }

    #[tokio::test]
    async fn should_prove_with_another_source_after_one_fails() {
        let f = fixture(Network::Testnet);
        let failing = MockRelay::spawn(vec![reply(403, Vec::new())]);
        let answering = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let sources = vec![failing.url.clone(), answering.url.clone()];
        let provider = provider_for(&f, sources, quick());
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await;
        assert_eq!(key.expect("the second source proves it"), Some(f.key));
        assert_eq!(failing.requests().len(), 1);
        assert_eq!(answering.requests().len(), 1);
    }

    #[tokio::test]
    async fn should_leave_out_only_the_source_that_is_behind() {
        let f = fixture(Network::Testnet);
        // A proof from another checkpoint whose target is two blocks below
        // the fixture's: its height is judged before anything else.
        let behind: Value =
            serde_json::from_str(include_str!("../tests/data/proof-testnet-no-links.json"))
                .expect("fixture JSON");
        let behind = hex::decode(behind["bootstrap_hex"].as_str().expect("bootstrap_hex"))
            .expect("bootstrap hex");
        let lagging = MockRelay::spawn(vec![reply(200, behind)]);
        let proving = MockRelay::spawn(vec![Answer::Late(
            Duration::from_millis(500),
            200,
            f.bootstrap.clone(),
        )]);
        let timing = Timing {
            hedge_after: Duration::from_millis(50),
            ..quick()
        };
        let provider = provider_for(&f, vec![lagging.url.clone(), proving.url.clone()], timing);
        // Evidence at the checkpoint's height, which only a stand-in can give,
        // so that both relays are asked for their tip from the checkpoint.
        prove_at(&provider, &f, &f.checkpoint);
        // The fixture's target is exactly the lowest one this height accepts,
        // one DKG interval below it; the lagging one is two blocks lower.
        let height = f.target.height + DKG_INTERVAL_BLOCKS;
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, height).await;
        assert_eq!(key.expect("the other source proves it"), Some(f.key));
        assert_eq!(lagging.heights(), [json!(0)]);
        assert_eq!(proving.requests().len(), 1);
    }

    #[tokio::test]
    async fn should_end_a_fetch_once_every_source_is_behind() {
        let f = fixture(Network::Testnet);
        let earlier = earlier_fixture();
        let behind = || vec![reply(200, earlier.bootstrap.clone())];
        let relays = [MockRelay::spawn(behind()), MockRelay::spawn(behind())];
        let sources = relays.iter().map(|relay| relay.url.clone()).collect();
        let provider = provider_for(&f, sources, quick());
        prove_at(&provider, &f, &earlier.checkpoint);
        // One past what the relays' latest ChainLock serves.
        let height = earlier.target.height + DKG_INTERVAL_BLOCKS + 1;
        let reason =
            unavailable_reason(fetch(&provider, f.quorum_type, f.quorum_hash, height).await);
        assert_eq!(reason.matches("latest ChainLock").count(), 2, "{reason}");
        for relay in &relays {
            assert_eq!(relay.heights(), [json!(0)], "{reason}");
        }
        assert_eq!(provider.inner.fetches.cooling(), [false, false]);
    }

    #[tokio::test]
    async fn should_wait_for_a_place_before_asking_again_after_a_backoff() {
        let f = fixture(Network::Testnet);
        let (b, c) = ([0x21; 32], [0x22; 32]);
        let slow_gateway = || {
            vec![
                Answer::Late(Duration::from_millis(1500), 502, Vec::new()),
                reply(502, Vec::new()),
            ]
        };
        let relay = MockRelay::spawn_by_quorum(vec![
            (
                f.quorum_hash,
                vec![reply(503, Vec::new()), reply(200, f.bootstrap.clone())],
            ),
            (b, slow_gateway()),
            (c, slow_gateway()),
        ]);
        let timing = Timing {
            first_retry: Duration::from_millis(300),
            deadline: Duration::from_secs(10),
            ..Timing::default()
        };
        let provider = provider_for(&f, vec![relay.url.clone()], timing);
        let height = f.target.height;
        let fetches = &provider.inner.fetches;
        let mut first = pin!(fetch(&provider, f.quorum_type, f.quorum_hash, height));
        // The first quorum is answered 503 and gives its place up to wait.
        drive_until(first.as_mut(), || {
            relay.arrivals(f.quorum_hash).len() == 1 && fetches.places() == 0
        })
        .await;
        // B and C take both places while it waits; a native fetch runs only
        // while polled, so it cannot ask again meanwhile.
        let mut later = pin!(async {
            futures::join!(
                fetch(&provider, f.quorum_type, b, height),
                fetch(&provider, f.quorum_type, c, height)
            )
        });
        drive_until(later.as_mut(), || fetches.places() == 2).await;
        let (key, (b_result, c_result)) = futures::join!(first, later);
        assert_eq!(key.expect("proven once a place is free"), Some(f.key));
        assert!(b_result.is_err() && c_result.is_err());

        let first_asked = relay.arrivals(f.quorum_hash);
        let b_asked = relay.arrivals(b);
        assert_eq!(first_asked.len(), 2);
        // Without the limit the retry would follow the 503 after 300 ms; it
        // came only once B and C had their answers, 1.5 s after asking.
        assert!(
            first_asked[1] >= b_asked[0] + Duration::from_millis(1400),
            "asked again too early"
        );
        assert!(
            relay.most_open() <= 2,
            "{} requests open at once",
            relay.most_open()
        );
    }

    #[tokio::test]
    async fn should_cool_down_a_source_that_fails_early_on_a_request_the_deadline_shortened() {
        let f = fixture(Network::Testnet);
        let hung = MockRelay::spawn(vec![Answer::Hang(Duration::from_secs(20))]);
        let timing = Timing {
            deadline: Duration::from_secs(2),
            hedge_after: Duration::from_millis(100),
            ..quick()
        };
        let provider = provider_for(&f, vec![hung.url.clone(), refused_url()], timing);
        unavailable_reason(fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await);
        // The hung request was cut short by the deadline; the refusal was not.
        assert_eq!(provider.inner.fetches.cooling(), [false, true]);
    }

    #[tokio::test]
    async fn should_stop_asking_a_relay_that_stays_busy() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn((0..8).map(|_| reply(503, Vec::new())).collect());
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let started = Instant::now();
        let reason = unavailable_reason(
            fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
        );
        assert!(reason.contains("not asked again"), "{reason}");
        assert_eq!(relay.requests().len(), 3);
        assert!(started.elapsed() < Duration::from_secs(10), "{reason}");
        assert_eq!(provider.inner.fetches.cooling(), [false]);
    }

    #[tokio::test]
    async fn should_retry_a_busy_relay_without_cooling_it_down() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![
            reply(503, b"busy".to_vec()),
            reply(200, f.bootstrap.clone()),
        ]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let key = fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await;
        assert_eq!(key.expect("proven after the retry"), Some(f.key));
        assert_eq!(relay.requests().len(), 2);
    }

    #[tokio::test]
    async fn should_cool_down_a_relay_that_times_out_upstream() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![reply(504, Vec::new())]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let reason = unavailable_reason(
            fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
        );
        assert!(reason.contains("HTTP 504"), "{reason}");
        let other =
            unavailable_reason(fetch(&provider, f.quorum_type, [0x11; 32], f.target.height).await);
        assert!(other.contains("cooling down"), "{other}");
        assert_eq!(relay.requests().len(), 1);
    }

    #[tokio::test]
    async fn should_keep_the_first_key_when_a_proof_opens_another() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let quorum = (f.quorum_type, f.quorum_hash);
        // A key proven earlier, at a height below the requested one.
        provider
            .inner
            .fetches
            .publish(quorum, [1; 48], &f.checkpoint)
            .expect("an earlier proof");
        let reason = unavailable_reason(
            fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
        );
        assert!(reason.contains("different key"), "{reason}");
        let cached =
            provider.get_quorum_public_key(f.quorum_type, f.quorum_hash, f.checkpoint.height);
        assert_eq!(cached.expect("still cached"), [1; 48]);
        assert!(provider
            .get_quorum_public_key(f.quorum_type, f.quorum_hash, f.target.height)
            .is_err());
    }

    #[tokio::test]
    async fn should_refuse_oversized_answers() {
        let f = fixture(Network::Testnet);
        let declared = Answer::Reply {
            status: 200,
            headers: vec![("Content-Length", (MAX_PROOF_BYTES + 1).to_string())],
            body: Vec::new(),
        };
        let chunked = Answer::Chunked {
            size: 64 * 1024,
            chunks: MAX_PROOF_BYTES / (64 * 1024) + 2,
        };
        for answer in [declared, chunked] {
            let relay = MockRelay::spawn(vec![answer]);
            let provider = provider_for(&f, vec![relay.url.clone()], quick());
            let reason = unavailable_reason(
                fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
            );
            assert!(reason.contains("more than a proof can be"), "{reason}");
            assert_eq!(provider.cached_quorum_count(), 0);
        }
    }

    #[tokio::test]
    async fn should_reject_a_proof_with_a_flipped_byte() {
        let f = fixture(Network::Testnet);
        let mut corrupt = f.bootstrap.clone();
        let middle = corrupt.len() / 2;
        corrupt[middle] ^= 1;
        let relay = MockRelay::spawn(vec![reply(200, corrupt)]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let reason = unavailable_reason(
            fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
        );
        assert!(reason.contains("invalid proof"), "{reason}");
        assert_eq!(provider.cached_quorum_count(), 0);
        assert_eq!(provider.latest_verified_state(), f.checkpoint);
    }

    #[tokio::test]
    async fn should_cache_nothing_from_a_proof_of_another_quorum() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let provider = provider_for(&f, vec![relay.url.clone()], quick());
        let reason =
            unavailable_reason(fetch(&provider, f.quorum_type, [0x11; 32], f.target.height).await);
        assert!(
            reason.contains("opens the requested quorum 0 times"),
            "{reason}"
        );
        assert_eq!(provider.cached_quorum_count(), 0);
        assert_eq!(provider.latest_verified_state(), f.checkpoint);
    }

    #[tokio::test]
    async fn should_not_follow_redirects() {
        let f = fixture(Network::Testnet);
        let target = MockRelay::spawn(vec![reply(200, f.bootstrap.clone())]);
        let redirect = MockRelay::spawn(vec![Answer::Reply {
            status: 302,
            headers: vec![("Location", format!("{}/proofs", target.url))],
            body: Vec::new(),
        }]);
        let provider = provider_for(&f, vec![redirect.url.clone()], quick());
        let reason = unavailable_reason(
            fetch(&provider, f.quorum_type, f.quorum_hash, f.target.height).await,
        );
        assert!(reason.contains("HTTP 302"), "{reason}");
        assert_eq!(redirect.requests().len(), 1);
        assert!(target.requests().is_empty(), "the redirect was followed");
        assert_eq!(provider.cached_quorum_count(), 0);
    }

    #[tokio::test]
    async fn should_not_start_proving_a_third_quorum_at_once() {
        let f = fixture(Network::Testnet);
        let relay = MockRelay::spawn(vec![
            Answer::Hang(Duration::from_secs(5)),
            Answer::Hang(Duration::from_secs(5)),
        ]);
        let timing = Timing {
            deadline: Duration::from_millis(500),
            request_timeout: Duration::from_millis(500),
            ..quick()
        };
        let provider = provider_for(&f, vec![relay.url.clone()], timing);
        let height = f.target.height;
        let results =
            join_all([1u8, 2, 3].map(|seed| fetch(&provider, f.quorum_type, [seed; 32], height)))
                .await;
        let reasons: Vec<_> = results.into_iter().map(unavailable_reason).collect();
        assert!(
            reasons[2].contains("other quorums are being proven"),
            "{reasons:?}"
        );
    }

    #[test]
    fn should_ask_lower_by_one_dkg_interval_of_the_platform_quorums() {
        for network in [Network::Mainnet, Network::Testnet] {
            let interval = u32::from(network.platform_type().params().dkg_interval);
            assert_eq!(interval, DKG_INTERVAL_BLOCKS, "{network:?}");
        }
    }

    #[test]
    fn should_reject_quorums_it_never_proves() {
        let f = fixture(Network::Testnet);
        let provider = provider_for(&f, vec!["https://relay.example".to_string()], quick());
        for (quorum_type, height) in [(4, 1), (1, 1), (f.quorum_type, i32::MAX as u32 + 1)] {
            assert!(provider
                .fetch_quorum_public_key(quorum_type, [1; 32], height)
                .is_none());
            assert!(matches!(
                provider.get_quorum_public_key(quorum_type, [1; 32], height),
                Err(ContextProviderError::InvalidQuorum(_))
            ));
        }
    }

    fn with_sources(
        sources: &[&str],
    ) -> Result<VerifiedHttpContextProvider, VerifiedContextProviderError> {
        let checkpoint = VerifiedHttpContextProvider::embedded_checkpoint(Network::Testnet)
            .expect("embedded checkpoint");
        VerifiedHttpContextProvider::with_checkpoint(
            Network::Testnet,
            checkpoint,
            sources.iter().map(|source| source.to_string()).collect(),
            cache_size(),
        )
    }

    #[test]
    fn should_accept_only_https_sources_or_plain_http_on_loopback() {
        for good in [
            "https://quorums.testnet.networks.dash.org",
            "https://relay.example/base/",
            "http://127.0.0.1:8080",
            "http://127.1.2.3",
            "http://[::1]:9000",
            "http://localhost:1234",
            // Hosts are not resolved when the provider is built.
            "https://does-not-resolve.invalid",
        ] {
            assert!(with_sources(&[good]).is_ok(), "{good}");
        }
        for bad in [
            "http://relay.example",
            "http://10.0.0.1",
            "ftp://relay.example",
            "https://user:secret@relay.example",
            "https://relay.example/?key=1",
            "https://relay.example/#top",
            "relay.example",
            "data:text/plain,proof",
        ] {
            assert!(
                matches!(
                    with_sources(&[bad]),
                    Err(VerifiedContextProviderError::InvalidSource(_))
                ),
                "{bad}"
            );
        }
        assert!(with_sources(&[]).is_err());
        let many: Vec<_> = (0..9)
            .map(|n| format!("https://relay{n}.example"))
            .collect();
        let many: Vec<_> = many.iter().map(String::as_str).collect();
        assert!(with_sources(&many).is_err());
        assert!(with_sources(&many[..8]).is_ok());
        assert!(
            with_sources(&["https://relay.example", "https://relay.example/"]).is_err(),
            "the same relay twice"
        );
        assert!(
            with_sources(&["https://relay.example/a", "https://relay.example/a/"]).is_err(),
            "one relay with and without a trailing slash"
        );
    }

    #[test]
    fn should_post_to_proofs_under_each_source() {
        for (source, endpoint) in [
            ("https://relay.example", "https://relay.example/proofs"),
            ("https://relay.example/", "https://relay.example/proofs"),
            (
                "https://relay.example/a/b",
                "https://relay.example/a/b/proofs",
            ),
            ("https://relay.example/a/", "https://relay.example/a/proofs"),
        ] {
            let url = parse_source(source).expect("a source");
            assert_eq!(
                proofs_endpoint(&url).expect("an endpoint").as_str(),
                endpoint
            );
        }
    }

    #[test]
    fn should_refuse_a_cache_smaller_than_the_active_quorums() {
        for network in [Network::Mainnet, Network::Testnet] {
            let too_small = NonZeroUsize::new(23).expect("non-zero");
            assert!(matches!(
                VerifiedHttpContextProvider::new(network, too_small),
                Err(VerifiedContextProviderError::CacheTooSmall {
                    given: 23,
                    minimum: 24
                })
            ));
            let smallest = NonZeroUsize::new(24).expect("non-zero");
            assert!(VerifiedHttpContextProvider::new(network, smallest).is_ok());
        }
    }

    #[test]
    fn should_build_only_for_mainnet_and_testnet_with_a_matching_checkpoint() {
        for network in [Network::Devnet, Network::Regtest] {
            assert!(matches!(
                VerifiedHttpContextProvider::new(network, cache_size()),
                Err(VerifiedContextProviderError::UnsupportedNetwork(_))
            ));
        }
        let mainnet = VerifiedHttpContextProvider::embedded_checkpoint(Network::Mainnet)
            .expect("mainnet checkpoint");
        // Releases move the checkpoints forward, never back.
        assert_eq!(mainnet.network, ProofNetwork::Mainnet);
        assert!(mainnet.height >= 2_550_000);
        let mismatched = VerifiedHttpContextProvider::with_checkpoint(
            Network::Testnet,
            mainnet.clone(),
            vec!["https://relay.example".to_string()],
            cache_size(),
        );
        assert!(matches!(
            mismatched,
            Err(VerifiedContextProviderError::InvalidCheckpoint(_))
        ));
        let mut empty = mainnet;
        empty.quorum_root = [0; 32];
        assert!(matches!(
            VerifiedHttpContextProvider::with_checkpoint(
                Network::Mainnet,
                empty,
                vec!["https://relay.example".to_string()],
                cache_size(),
            ),
            Err(VerifiedContextProviderError::InvalidCheckpoint(_))
        ));

        let testnet = VerifiedHttpContextProvider::new(Network::Testnet, cache_size())
            .expect("a testnet provider without network access");
        assert_eq!(
            *testnet.checkpoint(),
            VerifiedHttpContextProvider::embedded_checkpoint(Network::Testnet)
                .expect("testnet checkpoint")
        );
        assert_eq!(testnet.checkpoint().network, ProofNetwork::Testnet);
        assert!(testnet.checkpoint().height >= 1_560_000);
        assert_eq!(testnet.latest_verified_state(), *testnet.checkpoint());
        assert_eq!(
            testnet.sources()[0].as_str(),
            "https://quorums.testnet.networks.dash.org/"
        );
    }

    #[test]
    fn should_serve_known_contracts_and_token_configurations_only() {
        let f = fixture(Network::Testnet);
        let provider = provider_for(&f, vec!["https://relay.example".to_string()], quick());
        let id = Identifier::from([7; 32]);
        assert!(provider
            .get_data_contract(&id, PlatformVersion::latest())
            .expect("a lookup")
            .is_none());
        assert!(provider
            .get_token_configuration(&id)
            .expect("a lookup")
            .is_none());
        assert_eq!(
            provider.get_platform_activation_height().expect("a height"),
            1_090_319
        );
    }

    /// The proof of a token's last claim is read with the token's configuration, and the SDK
    /// gives the provider the token's contract for it: a held contract answers for its tokens,
    /// at the version held.
    #[test]
    fn should_serve_the_token_configuration_of_a_held_contract() {
        use dpp::data_contract::accessors::v0::DataContractV0Setters;
        use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
        use dpp::data_contract::associated_token::token_configuration::accessors::v0::{
            TokenConfigurationV0Getters, TokenConfigurationV0Setters,
        };
        use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;

        let provider = with_sources(&["https://127.0.0.1"]).expect("a provider");
        let mut contract = empty_contract(Identifier::from([9; 32]));
        let mut configuration =
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
        configuration.set_base_supply(1_000);
        contract.add_token(3, configuration.clone());
        let token_id = contract.token_id(3).expect("the token's id");
        assert!(provider
            .get_token_configuration(&token_id)
            .expect("a lookup")
            .is_none());

        provider.register_data_contract(Arc::new(contract.clone()));
        assert_eq!(
            provider
                .get_token_configuration(&token_id)
                .expect("a lookup"),
            Some(configuration.clone())
        );
        assert!(
            provider
                .get_token_configuration(&Identifier::from([9; 32]))
                .expect("a lookup")
                .is_none(),
            "only the token's own id answers"
        );

        configuration.set_base_supply(2_000);
        contract.add_token(3, configuration.clone());
        contract.set_version(2);
        provider.register_data_contract(Arc::new(contract));
        assert_eq!(
            provider
                .get_token_configuration(&token_id)
                .expect("a lookup")
                .map(|held| held.base_supply()),
            Some(2_000),
            "the newer version held answers"
        );
    }

    /// A contract under `id` with no document type, as an application could preload one.
    fn empty_contract(id: Identifier) -> DataContract {
        use dpp::data_contract::config::DataContractConfig;
        use dpp::data_contract::v1::DataContractV1;
        use std::collections::BTreeMap;

        DataContract::V1(DataContractV1 {
            id,
            version: 1,
            owner_id: Identifier::from([2u8; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::default_for_version(PlatformVersion::latest())
                .expect("a default config"),
            schema_defs: None,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::new(),
            keywords: vec![],
            description: None,
        })
    }

    /// The token market contract does not exist before protocol version 17: no contract is
    /// served under its id then, not even one preloaded into the known contracts, whichever
    /// contract features the build has. From 15 the preloaded one is.
    #[test]
    fn should_refuse_a_preloaded_token_market_id_before_protocol_17_in_any_build() {
        let provider = with_sources(&["https://127.0.0.1"]).expect("a provider");
        let id = data_contracts::SystemDataContract::TokenMarket.id();
        provider.add_known_contract(empty_contract(id));

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(15).expect("protocol version 15"))
            .expect("a pre-activation lookup does not error")
            .is_none());
        assert!(provider
            .get_data_contract(&id, token_marketplace_version())
            .expect("the lookup succeeds at protocol version 17")
            .is_some());
    }

    /// The key exchange contract does not exist before protocol version 16: no contract is
    /// served under its id then, not even one preloaded into the known contracts, whichever
    /// contract features the build has. From 16 the preloaded one is.
    #[test]
    fn should_refuse_a_preloaded_key_exchange_id_before_protocol_16_in_any_build() {
        let provider = with_sources(&["https://127.0.0.1"]).expect("a provider");
        let id = data_contracts::SystemDataContract::KeyExchange.id();
        provider.add_known_contract(empty_contract(id));

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(15).expect("protocol version 15"))
            .expect("a pre-activation lookup does not error")
            .is_none());
        assert!(provider
            .get_data_contract(&id, &dpp::version::v16::PLATFORM_V16)
            .expect("the lookup succeeds at protocol version 16")
            .is_some());
    }

    /// A build loading the token market contract, with none preloaded, serves none before
    /// protocol version 17, without an error, and the system contract from 17.
    #[cfg(any(feature = "token-market-contract", feature = "all-system-contracts"))]
    #[test]
    fn should_load_the_token_market_contract_only_from_protocol_17() {
        let provider = with_sources(&["https://127.0.0.1"]).expect("a provider");
        let id = data_contracts::SystemDataContract::TokenMarket.id();

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(15).expect("protocol version 15"))
            .expect("a pre-activation lookup does not error")
            .is_none());
        let contract = provider
            .get_data_contract(&id, token_marketplace_version())
            .expect("the lookup succeeds at protocol version 17")
            .expect("the token market contract is served at protocol version 17");
        assert_eq!(contract.id(), id);
    }
}
