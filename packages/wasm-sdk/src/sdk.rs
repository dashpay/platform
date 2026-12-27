use crate::context_provider::{QuorumContext, WasmContext, WasmTrustedContext};
use crate::error::WasmSdkError;
use crate::verified_context::WasmVerifiedContext;
use crate::{contract_store, protocol_version_store};
use dash_sdk::dpp::dashcore::Network;
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters as _;
use dash_sdk::dpp::document::DocumentV0Getters as _;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::Document;
use dash_sdk::platform::{DataContract, Identifier};
use dash_sdk::sdk::{ProtocolVersionObserver, Uri};
use dash_sdk::{Sdk, SdkBuilder};
use futures::future::{FutureExt, LocalBoxFuture, Shared};
use rs_dapi_client::{Address, RequestSettings};
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_dpp2::DataContractWasm;
#[cfg(feature = "mocks")]
use {
    crate::state_transitions::batch::{BatchIntentWasm, BatchOptionsJs},
    dapi_grpc::{platform::v0::WaitForStateTransitionResultResponse, Message},
    dash_sdk::dpp::state_transition::proof_result::{
        StateTransitionProofOutcome, StateTransitionProofResult,
    },
    dash_sdk::platform::transition::batch::{
        BatchItemKind, BatchItemResult, VerifiedBatchFinalState,
    },
    drive_proof_verifier::types::IdentityContractNonceFetcher,
    wasm_bindgen::JsValue,
    wasm_dpp2::StateTransitionWasm,
};

/// One contract fetch in flight, shareable by every concurrent cache miss
/// for the same id. The output is cloned into each waiter, so it must be
/// `Clone` — which is why the error side is the (cloneable)
/// [`WasmSdkError`] rather than the SDK's own error.
type SharedContractFetch = Shared<LocalBoxFuture<'static, Result<DataContract, WasmSdkError>>>;

fn parse_addresses(addresses: &'static [&str]) -> Vec<Address> {
    addresses
        .iter()
        .filter_map(|addr| {
            Uri::from_maybe_shared(addr)
                .ok()
                .and_then(|uri| Address::try_from(uri).ok())
        })
        .collect()
}

fn default_local_addresses() -> Vec<Address> {
    parse_addresses(&["https://127.0.0.1:2443"])
}

#[wasm_bindgen]
#[derive(Clone)]
pub struct WasmSdk {
    sdk: Sdk,
    context: Option<QuorumContext>,
    /// Contract fetches currently on the wire, keyed by contract id.
    ///
    /// A cold cache is hit by a BURST, not a single call: an app's first
    /// paint fires several document queries against the same contract
    /// before any of them has cached it, and without this map every one
    /// of them would issue its own `getDataContract`. A miss either joins
    /// the fetch already in flight for its id or starts (and registers)
    /// one; the entry is removed by the fetch itself when it settles.
    /// `Rc<RefCell>` because the wasm target is single-threaded and the
    /// map is only ever touched between `.await`s.
    inflight_contract_fetches: Rc<RefCell<HashMap<Identifier, SharedContractFetch>>>,
    /// The version of each contract a private document read last persisted
    /// ([`Self::mark_contract_version_persisted`]), so a store walk, which
    /// reads the same contract for every page, persists it once a version
    /// rather than once a page: persisting parses the network's whole stored
    /// map. An entry is forgotten wherever this SDK removes or replaces the
    /// stored contract. `Rc<RefCell>` as for the fetches above.
    persisted_contract_versions: Rc<RefCell<HashMap<Identifier, u32>>>,
}

/// The contract store an SDK on `network` with `context` reads and writes; see
/// [`contract_store`].
fn contract_slot(network: Network, context: Option<&QuorumContext>) -> contract_store::Slot {
    match context {
        Some(QuorumContext::Verified(_)) => contract_store::Slot::verified(network),
        Some(QuorumContext::Trusted(_)) | None => contract_store::Slot::trusted(network),
    }
}

impl WasmSdk {
    fn new(sdk: Sdk, context: Option<QuorumContext>) -> Self {
        Self {
            sdk,
            context,
            inflight_contract_fetches: Rc::new(RefCell::new(HashMap::new())),
            persisted_contract_versions: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    fn contract_slot(&self) -> contract_store::Slot {
        contract_slot(self.sdk.network, self.context.as_ref())
    }
}

// Dereference WasmSdk to Sdk so that we can use &WasmSdk everywhere where &Sdk is needed
impl Deref for WasmSdk {
    type Target = Sdk;
    fn deref(&self) -> &Self::Target {
        &self.sdk
    }
}

impl AsRef<Sdk> for WasmSdk {
    fn as_ref(&self) -> &Sdk {
        &self.sdk
    }
}

#[wasm_bindgen]
impl WasmSdk {
    pub fn version(&self) -> u32 {
        self.sdk.version().protocol_version
    }

    /// Get reference to the inner SDK for direct gRPC calls
    pub(crate) fn inner_sdk(&self) -> &Sdk {
        &self.sdk
    }

    /// The trusted or verified quorum context, if one is attached
    pub(crate) fn quorum_context(&self) -> Option<&QuorumContext> {
        self.context.as_ref()
    }
}

impl WasmSdk {
    /// Add a data contract to the context provider's cache (and persist it,
    /// see [`Self::cache_contract`]).
    pub(crate) fn add_contract_to_context_cache(
        &self,
        contract: &dash_sdk::dpp::data_contract::DataContract,
    ) -> Result<(), crate::error::WasmSdkError> {
        self.cache_contract(contract.clone());
        Ok(())
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Forces reload of the identity nonce from Platform on the next state transition.
    #[wasm_bindgen(js_name = "refreshIdentityNonce")]
    pub async fn refresh_identity_nonce(&self, identity_id: wasm_dpp2::identifier::IdentifierWasm) {
        self.sdk.refresh_identity_nonce(&identity_id.into()).await;
    }

    /// Get a cached contract from the quorum context if available
    pub(crate) fn get_cached_contract(
        &self,
        contract_id: &dash_sdk::platform::Identifier,
    ) -> Option<std::sync::Arc<dash_sdk::platform::DataContract>> {
        self.context
            .as_ref()
            .and_then(|ctx| ctx.get_known_contract(contract_id))
    }

    /// Cache a contract in the quorum context, and persist it for the next
    /// page load (see [`contract_store`]).
    pub(crate) fn cache_contract(&self, contract: dash_sdk::platform::DataContract) {
        if let Some(ref context) = self.context {
            cache_contract_in_context(&self.sdk, context, contract);
        }
    }

    /// Whether `contract`'s version differs from the one last persisted for
    /// its id through this call: then it is recorded as persisted, and the
    /// caller persists it now ([`Self::cache_contract`]). A contract at the
    /// recorded version is persisted already, as nothing lowers a stored
    /// version without [`Self::forget_persisted_contract_version`].
    pub(crate) fn mark_contract_version_persisted(&self, contract: &DataContract) -> bool {
        self.persisted_contract_versions
            .borrow_mut()
            .insert(contract.id(), contract.version())
            != Some(contract.version())
    }

    /// The stored contract `contract_id` is removed or replaced: the next
    /// [`Self::mark_contract_version_persisted`] persists it again.
    fn forget_persisted_contract_version(&self, contract_id: &Identifier) {
        self.persisted_contract_versions
            .borrow_mut()
            .remove(contract_id);
    }

    /// Whether documents outrun the contract snapshot used by a query.
    /// Remove retained entries only when they are also below the highest
    /// observed version. A newer entry can survive while the query still
    /// needs a retry. Documents without a version stamp are ignored.
    pub(crate) fn drop_stale_contract<'a>(
        &self,
        contract: &dash_sdk::platform::DataContract,
        documents: impl IntoIterator<Item = &'a Document>,
    ) -> bool {
        let Some(observed_version) = documents
            .into_iter()
            .filter_map(|document| document.contract_version())
            .max()
        else {
            return false;
        };
        if observed_version <= contract.version() {
            return false;
        }
        let id = contract.id();
        if let Some(context) = &self.context {
            if context
                .get_known_contract(&id)
                .is_some_and(|retained| retained.version() < observed_version)
            {
                context.remove_known_contract(&id);
            }
        }
        contract_store::remove_if_older(
            self.contract_slot(),
            &id,
            observed_version,
            self.sdk.version(),
        );
        self.forget_persisted_contract_version(&id);
        true
    }

    /// Fetch a proved contract and cache it when its version is newer.
    pub(crate) async fn refresh_contract(
        &self,
        contract_id: dash_sdk::platform::Identifier,
    ) -> Result<dash_sdk::platform::DataContract, crate::error::WasmSdkError> {
        fetch_contract_into_cache(self.sdk.clone(), self.context.clone(), contract_id).await
    }

    /// Fetch a contract, checking the cache first.
    ///
    /// A miss does not always fetch: when a fetch for the same id is
    /// already in flight (another query missed the cold cache a moment
    /// ago), this call joins it. After success, a contract promoted while
    /// the fetch was pending takes precedence over its older result.
    pub(crate) async fn get_or_fetch_contract(
        &self,
        contract_id: dash_sdk::platform::Identifier,
    ) -> Result<dash_sdk::platform::DataContract, crate::error::WasmSdkError> {
        if let Some(cached) = self.get_cached_contract(&contract_id) {
            return Ok((*cached).clone());
        }

        let sdk = self.sdk.clone();
        let context = self.context.clone();
        let fetched = self
            .join_or_start_contract_fetch(contract_id, move || {
                fetch_contract_into_cache(sdk, context, contract_id)
            })
            .await?;
        Ok(self
            .get_cached_contract(&contract_id)
            .map(|cached| (*cached).clone())
            .unwrap_or(fetched))
    }

    /// Single-flight over contract fetches: join the fetch already in
    /// flight for `contract_id`, or start the one `make_fetch` builds and
    /// register it for later arrivals. The registration is removed by the
    /// fetch itself once it settles, AFTER the cache is seeded, so a call
    /// arriving after removal finds the cache rather than fetching again.
    ///
    /// `make_fetch` is only invoked when no fetch is in flight — the whole
    /// point — which is what the single-flight test pins.
    pub(crate) async fn join_or_start_contract_fetch<F>(
        &self,
        contract_id: Identifier,
        make_fetch: impl FnOnce() -> F,
    ) -> Result<DataContract, WasmSdkError>
    where
        F: Future<Output = Result<DataContract, WasmSdkError>> + 'static,
    {
        let fetch = {
            let mut inflight = self.inflight_contract_fetches.borrow_mut();
            match inflight.get(&contract_id) {
                Some(existing) => existing.clone(),
                None => {
                    let registry = Rc::clone(&self.inflight_contract_fetches);
                    let fetch = make_fetch();
                    let shared: SharedContractFetch = async move {
                        let result = fetch.await;
                        registry.borrow_mut().remove(&contract_id);
                        result
                    }
                    .boxed_local()
                    .shared();
                    inflight.insert(contract_id, shared.clone());
                    shared
                }
            }
        };
        fetch.await
    }

    /// Remove a contract from the cache and from the persisted store.
    pub(crate) fn remove_cached_contract(
        &self,
        contract_id: &dash_sdk::platform::Identifier,
    ) -> bool {
        contract_store::remove(self.contract_slot(), contract_id);
        self.forget_persisted_contract_version(contract_id);
        self.context
            .as_ref()
            .map(|ctx| ctx.remove_known_contract(contract_id))
            .unwrap_or(false)
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Seed the contract cache with a contract the caller already holds: a
    /// snapshot bundled with the app, or one it just published. Queries against
    /// it then need no contract fetch, and it is persisted like a fetched one.
    /// Pair with `getDataContractsLatestVersions` (off the critical path) to
    /// learn whether the held contract is still the network's current version.
    ///
    /// Returns false when the SDK has no trusted or verified context to cache
    /// into.
    #[wasm_bindgen(js_name = "addKnownContract")]
    pub fn add_known_contract_js(&self, contract: &DataContractWasm) -> bool {
        let Some(context) = &self.context else {
            return false;
        };
        let contract: DataContract = contract.clone().into();
        contract_store::store(self.contract_slot(), &contract, self.sdk.version());
        self.forget_persisted_contract_version(&contract.id());
        context.replace_known_contract(contract);
        true
    }

    /// Remove a data contract from the cache.
    /// Returns true if the contract was in the cache and was removed.
    #[wasm_bindgen(js_name = "removeCachedContract")]
    pub fn remove_cached_contract_js(
        &self,
        #[wasm_bindgen(js_name = "contractId")] contract_id: &wasm_dpp2::identifier::IdentifierWasm,
    ) -> bool {
        let id: dash_sdk::platform::Identifier = (*contract_id).into();
        self.remove_cached_contract(&id)
    }
}

#[wasm_bindgen]
pub struct WasmSdkBuilder {
    inner: SdkBuilder,
    context: Option<QuorumContext>,
    /// True when the caller explicitly supplied an address list via
    /// `withAddresses(...)`. Preset constructors (mainnet/testnet/local/
    /// newDevnet) leave this `false` so that `withTrustedContext` is free
    /// to substitute its discovered masternode addresses. When `true`,
    /// `withTrustedContext` keeps the user-provided addresses and only
    /// attaches the context for proof verification.
    has_user_addresses: bool,
    /// The network the builder targets; selects the persisted protocol-version
    /// slot (see [`protocol_version_store`]).
    network: Network,
    /// True once the caller chose a version through `withVersion(...)`. The
    /// persisted version is then neither read nor written: a pinned SDK never
    /// ratchets, and the caller's choice wins.
    version_configured: bool,
}

impl Deref for WasmSdkBuilder {
    type Target = SdkBuilder;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for WasmSdkBuilder {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

/// Writes each version auto-detect ratchets to into the store for `network`, so the next
/// SDK starts there.
fn persist_protocol_version(network: Network) -> ProtocolVersionObserver {
    Arc::new(move |version| protocol_version_store::store(network, version))
}

#[wasm_bindgen]
impl WasmSdkBuilder {
    /// Get the latest platform version number
    #[wasm_bindgen(js_name = "getLatestVersionNumber")]
    pub fn get_latest_version_number() -> u32 {
        PlatformVersion::latest().protocol_version
    }

    /// Create a new SdkBuilder with specific addresses and network.
    ///
    /// # Arguments
    /// * `addresses` - Array of HTTPS URLs (e.g., ["https://127.0.0.1:1443"])
    /// * `network` - Network identifier: "mainnet", "testnet", "devnet", or "local"
    #[wasm_bindgen(js_name = "withAddresses")]
    pub fn new_with_addresses(
        addresses: Vec<String>,
        network: String,
    ) -> Result<Self, WasmSdkError> {
        use dash_sdk::dpp::dashcore::Network;
        use dash_sdk::sdk::Uri;

        if addresses.is_empty() {
            return Err(WasmSdkError::invalid_argument(
                "Addresses must be a non-empty array",
            ));
        }
        let parsed_addresses: Result<Vec<Address>, _> = addresses
            .into_iter()
            .map(|addr| {
                addr.parse::<Uri>()
                    .map_err(|e| format!("Invalid URI '{}': {}", addr, e))
                    .and_then(|uri| {
                        Address::try_from(uri).map_err(|e| format!("Invalid address: {}", e))
                    })
            })
            .collect();

        let parsed_addresses = parsed_addresses.map_err(WasmSdkError::invalid_argument)?;

        let network = match network.to_lowercase().as_str() {
            "mainnet" => Network::Mainnet,
            "testnet" => Network::Testnet,
            "devnet" => Network::Devnet,
            "local" => Network::Regtest,
            _ => {
                return Err(WasmSdkError::invalid_argument(format!(
                    "Invalid network '{}'. Expected: mainnet, testnet, devnet, or local",
                    network
                )));
            }
        };

        let address_list = dash_sdk::sdk::AddressList::from_iter(parsed_addresses);
        let sdk_builder = SdkBuilder::new(address_list)
            .with_network(network)
            .with_context_provider(WasmContext {});

        Ok(Self {
            inner: sdk_builder,
            context: None,
            has_user_addresses: true,
            network,
            version_configured: false,
        })
    }

    #[wasm_bindgen(js_name = "mainnet")]
    pub fn new_mainnet() -> Self {
        let sdk_builder = SdkBuilder::new_mainnet().with_context_provider(WasmContext {});

        Self {
            inner: sdk_builder,
            context: None,
            has_user_addresses: false,
            network: Network::Mainnet,
            version_configured: false,
        }
    }

    #[wasm_bindgen(js_name = "testnet")]
    pub fn new_testnet() -> Self {
        let sdk_builder = SdkBuilder::new_testnet().with_context_provider(WasmContext {});

        Self {
            inner: sdk_builder,
            context: None,
            has_user_addresses: false,
            network: Network::Testnet,
            version_configured: false,
        }
    }

    /// Create a new SdkBuilder preconfigured for a devnet.
    ///
    /// Devnets have no built-in default address list. The returned builder
    /// is expected to be paired with either explicit addresses (via the
    /// `withAddresses` variant) or a `WasmTrustedContext` from
    /// `WasmTrustedContext.prefetchDevnet(name)`, whose discovered addresses
    /// will be substituted via `withTrustedContext`.
    #[wasm_bindgen(js_name = "newDevnet")]
    pub fn new_devnet() -> Self {
        let sdk_builder = SdkBuilder::new(dash_sdk::sdk::AddressList::default())
            .with_network(dash_sdk::dpp::dashcore::Network::Devnet)
            .with_context_provider(WasmContext {});

        Self {
            inner: sdk_builder,
            context: None,
            has_user_addresses: false,
            network: Network::Devnet,
            version_configured: false,
        }
    }

    /// Create a new SdkBuilder preconfigured for a local network using default dashmate gateway.
    #[wasm_bindgen(js_name = "local")]
    pub fn new_local() -> Self {
        let address_list = dash_sdk::sdk::AddressList::from_iter(default_local_addresses());
        let sdk_builder = SdkBuilder::new(address_list)
            .with_network(dash_sdk::dpp::dashcore::Network::Regtest)
            .with_context_provider(WasmContext {});

        Self {
            inner: sdk_builder,
            context: None,
            has_user_addresses: false,
            network: Network::Regtest,
            version_configured: false,
        }
    }

    /// Attach a pre-fetched trusted context to this builder.
    ///
    /// The context provides quorum keys for proof verification and
    /// discovered masternode addresses for network connectivity.
    ///
    /// Address-list behavior:
    /// - If the builder was created via a preset (`mainnet`, `testnet`,
    ///   `local`, `newDevnet`) and the context has discovered addresses,
    ///   those discovered addresses replace the preset's default list.
    /// - If the builder was created via `withAddresses(...)`, the
    ///   user-provided addresses are preserved and discovered addresses
    ///   from the context are ignored. The context is still attached for
    ///   proof verification. Prefetch such a context with
    ///   `discoverAddresses: false` to skip the discovery request outright.
    ///
    /// Like the Rust SDK's builder, the context attached last is the one the
    /// SDK uses: this replaces any trusted or verified context attached
    /// before.
    ///
    /// # Example
    /// ```javascript
    /// const context = await WasmTrustedContext.prefetchTestnet();
    /// const builder = WasmSdkBuilder.testnet().withTrustedContext(context);
    /// const sdk = builder.build();
    /// ```
    #[wasm_bindgen(js_name = "withTrustedContext")]
    pub fn with_trusted_context(self, context: &WasmTrustedContext) -> Self {
        let discovered = context.discovered_addresses();

        // Substitute discovered addresses only when the caller did not
        // explicitly supply their own via `withAddresses(...)`.
        let inner = if !self.has_user_addresses && !discovered.is_empty() {
            let address_list = dash_sdk::sdk::AddressList::from_iter(discovered.to_vec());
            self.inner
                .with_address_list(address_list)
                .with_context_provider(context.clone())
        } else {
            self.inner.with_context_provider(context.clone())
        };

        Self {
            inner,
            context: Some(context.clone().into()),
            ..self
        }
    }

    /// Attach a verified context to this builder: quorum keys are then
    /// proven with DIP 175 proofs instead of taken from the quorum service
    /// on trust.
    ///
    /// A verified context discovers no masternode addresses, so the builder
    /// keeps the addresses it has: its preset (`mainnet`, `testnet`) or
    /// explicit (`withAddresses`) list, or those a trusted context attached
    /// before it discovered.
    ///
    /// Like the Rust SDK's builder, the context attached last is the one the
    /// SDK uses: this replaces any trusted or verified context attached
    /// before. `build()` throws, as the Rust SDK refuses the
    /// configuration, when the context is for another network than the
    /// builder or proofs were turned off with `withProofs(false)`.
    ///
    /// # Example
    /// ```javascript
    /// const context = WasmVerifiedContext.testnet();
    /// const sdk = WasmSdkBuilder.testnet().withVerifiedContext(context).build();
    /// // Later, save where proofs got to for the next start:
    /// localStorage.setItem('continuation', JSON.stringify(context.continuation()));
    /// ```
    #[wasm_bindgen(js_name = "withVerifiedContext")]
    pub fn with_verified_context(self, context: &WasmVerifiedContext) -> Self {
        let provider = context.provider().clone();
        Self {
            inner: self.inner.with_context_provider(provider.clone()),
            context: Some(QuorumContext::Verified(provider)),
            ..self
        }
    }

    pub fn build(self) -> Result<WasmSdk, WasmSdkError> {
        let mut inner = self.inner;
        if !self.version_configured {
            // Start where the last SDK for this network ended, so the first proved
            // request already runs at the version the network reported, and keep
            // the store current as auto-detect ratchets further. Persisted for
            // mainnet and testnet only; see `protocol_version_store`.
            let network = self.network;
            if let Some(version) = protocol_version_store::load(network) {
                inner = inner.with_initial_version(version);
            }
            inner = inner.with_protocol_version_observer(persist_protocol_version(network));
        }
        let sdk = inner.build().map_err(WasmSdkError::from)?;
        // Contracts fetched on earlier page loads: seed the quorum context's
        // cache so the first proved document query needs no contract round
        // trip. Persisted for mainnet and testnet only; see `contract_store`.
        if let Some(context) = &self.context {
            let slot = contract_slot(self.network, Some(context));
            for contract in contract_store::load_all(slot, sdk.version()) {
                cache_contract_in_context(&sdk, context, contract);
            }
        }
        Ok(WasmSdk::new(sdk, self.context))
    }

    #[wasm_bindgen(js_name = "withContextProvider")]
    pub fn with_context_provider(
        self,
        #[wasm_bindgen(js_name = "contextProvider")] context_provider: WasmContext,
    ) -> Self {
        Self {
            inner: self.inner.with_context_provider(context_provider),
            context: None,
            ..self
        }
    }

    /// Configure platform version to use.
    ///
    /// Available versions:
    /// - 1: Platform version 1
    /// - 2: Platform version 2
    /// - ... up to latest version
    ///
    /// When not set, the SDK follows the network's protocol version instead of
    /// pinning one.
    #[wasm_bindgen(js_name = "withVersion")]
    pub fn with_version(
        self,
        #[wasm_bindgen(js_name = "versionNumber")] version_number: u32,
    ) -> Result<Self, WasmSdkError> {
        let version = PlatformVersion::get(version_number).map_err(|e| {
            WasmSdkError::invalid_argument(format!(
                "Invalid platform version {}: {}",
                version_number, e
            ))
        })?;

        Ok(Self {
            inner: self.inner.with_version(version),
            version_configured: true,
            ..self
        })
    }

    /// Configure request settings for the SDK.
    ///
    /// Settings include:
    /// - connect_timeout_ms: Timeout for establishing connection (in milliseconds)
    /// - timeout_ms: Timeout for single request (in milliseconds)
    /// - retries: Number of retries in case of failed requests
    /// - ban_failed_address: Whether to ban DAPI address if node not responded or responded with error
    #[wasm_bindgen(js_name = "withSettings")]
    pub fn with_settings(
        self,
        #[wasm_bindgen(js_name = "connectTimeoutMs")] connect_timeout_ms: Option<u32>,
        #[wasm_bindgen(js_name = "timeoutMs")] timeout_ms: Option<u32>,
        retries: Option<u32>,
        #[wasm_bindgen(js_name = "banFailedAddress")] ban_failed_address: Option<bool>,
    ) -> Self {
        let mut settings = RequestSettings::default();

        if let Some(connect_timeout) = connect_timeout_ms {
            settings.connect_timeout = Some(Duration::from_millis(connect_timeout as u64));
        }

        if let Some(timeout) = timeout_ms {
            settings.timeout = Some(Duration::from_millis(timeout as u64));
        }

        if let Some(retries) = retries {
            settings.retries = Some(retries as usize);
        }

        if let Some(ban) = ban_failed_address {
            settings.ban_failed_address = Some(ban);
        }

        Self {
            inner: self.inner.with_settings(settings),
            ..self
        }
    }

    #[wasm_bindgen(js_name = "withProofs")]
    pub fn with_proofs(
        self,
        #[wasm_bindgen(js_name = "enableProofs")] enable_proofs: bool,
    ) -> Self {
        Self {
            inner: self.inner.with_proofs(enable_proofs),
            ..self
        }
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Configure tracing/logging level or filter (static, global)
    ///
    /// Accepts simple levels: "off", "error", "warn", "info", "debug", "trace"
    /// or a full EnvFilter string like: "wasm_sdk=debug,rs_dapi_client=warn"
    #[wasm_bindgen(js_name = "setLogLevel")]
    pub fn set_log_level(
        #[wasm_bindgen(js_name = "levelOrFilter")] level_or_filter: &str,
    ) -> Result<(), WasmSdkError> {
        crate::logging::set_log_level(level_or_filter)
    }
}

#[wasm_bindgen]
impl WasmSdkBuilder {
    /// Configure tracing/logging via the builder
    /// Returns a new builder with logging configured
    #[wasm_bindgen(js_name = "withLogs")]
    pub fn with_logs(
        self,
        #[wasm_bindgen(js_name = "levelOrFilter")] level_or_filter: &str,
    ) -> Result<Self, WasmSdkError> {
        crate::logging::set_log_level(level_or_filter)?;
        Ok(self)
    }
}

#[cfg(feature = "mocks")]
#[wasm_bindgen]
impl WasmSdk {
    /// Replay the signed note-create fixture against an actual one-item intent.
    /// Mock nonce discovery and the wire response, retaining state proof verification.
    #[wasm_bindgen(js_name = mockDocumentIntent)]
    pub async fn mock_document_intent(
        context: &WasmTrustedContext,
        contract: &DataContractWasm,
        options: BatchOptionsJs,
        response: &[u8],
    ) -> Result<BatchIntentWasm, JsValue> {
        let mut sdk = SdkBuilder::new_mock()
            .with_network(Network::Regtest)
            .with_version(PlatformVersion::latest())
            .with_context_provider(context.clone())
            .with_time_tolerance(None)
            .build()
            .map_err(WasmSdkError::from)?;
        let contract: DataContract = contract.clone().into();
        sdk.mock()
            .expect_fetch(
                (Identifier::new([0x42; 32]), contract.id()),
                Some(IdentityContractNonceFetcher(1)),
            )
            .await
            .map_err(WasmSdkError::from)?;
        sdk.mock().set_response_height(99);
        context.add_known_contract(contract);
        let client = Self::new(sdk.clone(), Some(context.clone().into()));
        let intent = client.build_batch(options).await?;
        let attempts = intent.attempts().await?;
        let [attempt] = attempts.as_slice() else {
            return Err(WasmSdkError::generic("Expected one signed document attempt").into());
        };
        let response = WaitForStateTransitionResultResponse::decode(response)
            .map_err(|e| WasmSdkError::invalid_argument(e.to_string()))?;
        sdk.mock()
            .expect_raw_wait(attempt.as_ref(), response)
            .await
            .map_err(WasmSdkError::from)?;
        Ok(intent)
    }

    /// Isolated mock transport for the two-delete fixture. Drive rejects a
    /// merged snapshot while the protocol limit is one. The signed receipt
    /// still goes through the normal quorum and transaction checks.
    #[wasm_bindgen(js_name = mockBatchWait)]
    pub async fn mock_batch_wait(
        context: &WasmTrustedContext,
        batch: &StateTransitionWasm,
        response: &[u8],
    ) -> Result<WasmSdk, WasmSdkError> {
        let mut sdk = SdkBuilder::new_mock()
            .with_network(Network::Regtest)
            .with_version(PlatformVersion::latest())
            .with_context_provider(context.clone())
            .build()?;
        let response = WaitForStateTransitionResultResponse::decode(response)
            .map_err(|e| WasmSdkError::invalid_argument(e.to_string()))?;
        let snapshot = VerifiedBatchFinalState {
            items: (0..2)
                .map(|item_index| BatchItemResult {
                    item_index,
                    kind: BatchItemKind::DocumentDelete,
                    entries: vec![],
                })
                .collect(),
            batch_entries: vec![],
        };
        sdk.mock()
            .expect_batch_wait(
                &batch.into(),
                response,
                Some(
                    StateTransitionProofOutcome::affected_state(
                        StateTransitionProofResult::VerifiedBatchFinalState(snapshot),
                    )
                    .with_owner_balance(Some(456)),
                ),
            )
            .await?;
        Ok(Self::new(sdk, Some(context.clone().into())))
    }
}

#[cfg(test)]
impl WasmSdkBuilder {
    pub(crate) fn has_user_addresses(&self) -> bool {
        self.has_user_addresses
    }
}

#[cfg(test)]
impl WasmSdk {
    /// Pair a mock `Sdk` with a trusted context so tests in sibling modules can
    /// drive the paths that read the contract and quorum caches.
    pub(crate) fn new_for_testing(sdk: Sdk, trusted_context: Option<WasmTrustedContext>) -> Self {
        Self::new(sdk, trusted_context.map(QuorumContext::from))
    }

    /// As [`Self::new_for_testing`], with either kind of quorum context. Only
    /// the native contract-cache tests need it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn new_for_testing_with_context(sdk: Sdk, context: Option<QuorumContext>) -> Self {
        Self::new(sdk, context)
    }

    /// How many contract fetches are registered as in flight right now.
    pub(crate) fn inflight_contract_fetch_count(&self) -> usize {
        self.inflight_contract_fetches.borrow().len()
    }
}

/// The one real contract fetch: a proved `DataContract::fetch`, whose
/// result seeds the quorum context's cache before it is handed back. Takes
/// the SDK and context by value so the returned future is `'static` and
/// can be registered as a shared in-flight fetch.
async fn fetch_contract_into_cache(
    sdk: Sdk,
    context: Option<QuorumContext>,
    contract_id: Identifier,
) -> Result<DataContract, WasmSdkError> {
    use dash_sdk::platform::Fetch;

    let contract = DataContract::fetch(&sdk, contract_id)
        .await?
        .ok_or_else(|| WasmSdkError::not_found("Data contract not found"))?;

    if let Some(context) = context {
        cache_contract_in_context(&sdk, &context, contract.clone());
    }

    Ok(contract)
}

/// Persist the retained memory entry so an older completion cannot write its
/// candidate back over a newer contract already shared by this context.
fn cache_contract_in_context(sdk: &Sdk, context: &QuorumContext, contract: DataContract) {
    let retained = context.add_known_contract_if_newer(contract);
    contract_store::store_if_newer(
        contract_slot(sdk.network, Some(context)),
        &retained,
        sdk.version(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract_store::Slot;
    use crate::error::WasmSdkErrorKind;
    use dash_sdk::dpp::data_contract::accessors::v0::{
        DataContractV0Getters, DataContractV0Setters,
    };
    use dash_sdk::dpp::prelude::DataContract;
    use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::platform::ContextProvider;
    use dash_sdk::sdk::Uri;
    use rs_dapi_client::Address;

    const USER_ADDR_1: &str = "https://203.0.113.10:1443";
    const USER_ADDR_2: &str = "https://203.0.113.11:1443";
    const DISCOVERED_ADDR_1: &str = "https://198.51.100.20:1443";
    const DISCOVERED_ADDR_2: &str = "https://198.51.100.21:1443";

    fn parse(addr: &'static str) -> Address {
        Address::try_from(Uri::from_maybe_shared(addr).unwrap()).unwrap()
    }

    fn user_builder() -> WasmSdkBuilder {
        WasmSdkBuilder::new_with_addresses(
            vec![USER_ADDR_1.to_string(), USER_ADDR_2.to_string()],
            "testnet".to_string(),
        )
        .expect("withAddresses should accept valid testnet addresses")
    }

    fn sdk_addresses(sdk: &WasmSdk) -> Vec<String> {
        sdk.address_list()
            .ban_info()
            .into_iter()
            .map(|info| info.uri.to_string())
            .collect()
    }

    /// Build the fixture at the SDK's own platform version. A contract fetched
    /// through the mock is deserialized at that version, and document types
    /// differ between versions, so a fixture pinned to `latest` would never
    /// compare equal to the round-tripped one.
    fn custom_contract(
        id_byte: u8,
        version: u32,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let mut contract = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("DPNS contract fixture should load");
        contract.set_id(dash_sdk::platform::Identifier::new([id_byte; 32]));
        contract.set_version(version);
        contract
    }

    #[test]
    fn with_addresses_sets_user_addresses_flag() {
        let b = user_builder();
        assert!(b.has_user_addresses());
    }

    #[test]
    fn preset_constructors_do_not_set_user_addresses_flag() {
        assert!(!WasmSdkBuilder::new_mainnet().has_user_addresses());
        assert!(!WasmSdkBuilder::new_testnet().has_user_addresses());
        assert!(!WasmSdkBuilder::new_local().has_user_addresses());
        assert!(!WasmSdkBuilder::new_devnet().has_user_addresses());
    }

    #[test]
    fn chain_methods_preserve_user_addresses_flag() {
        let b = user_builder()
            .with_proofs(true)
            .with_settings(Some(1000), Some(2000), Some(1), Some(false))
            .with_version(1)
            .expect("withVersion(1) is valid")
            .with_context_provider(WasmContext {})
            .with_logs("off")
            .expect("withLogs(\"off\") is valid");
        assert!(b.has_user_addresses());

        let preset = WasmSdkBuilder::new_testnet()
            .with_proofs(true)
            .with_settings(None, None, None, None);
        assert!(!preset.has_user_addresses());
    }

    /// The persisted protocol version seeds an unpinned builder, the version the
    /// SDK ratchets to is written back, and a pinned builder ignores the store.
    /// Runs natively against the thread-local storage fallback, so the same
    /// code path the browser takes is exercised without `localStorage`. That a
    /// ratchet calls the observer is dash-sdk's own test; it happens only on
    /// answers the SDK verified.
    #[test]
    fn persisted_protocol_version_seeds_unpinned_builders_and_ratchets_back() {
        use dash_sdk::dpp::dashcore::Network;
        use dash_sdk::sdk::min_protocol_version;

        let floor = min_protocol_version(Network::Testnet);
        let latest = dash_sdk::dpp::version::LATEST_VERSION;
        assert!(
            latest > floor,
            "the test needs a version above the testnet floor"
        );

        // Nothing stored: an unpinned testnet builder boots at the floor, and the
        // version it ratchets to is persisted.
        assert!(crate::protocol_version_store::load(Network::Testnet).is_none());
        let sdk = user_builder().build().expect("build");
        assert_eq!(sdk.version(), floor);
        persist_protocol_version(Network::Testnet)(latest);
        assert_eq!(
            crate::protocol_version_store::load(Network::Testnet).map(|v| v.protocol_version),
            Some(latest),
            "the observer must persist the ratcheted version"
        );

        // The next unpinned builder starts where the last one ended.
        let next = user_builder().build().expect("build");
        assert_eq!(
            next.version(),
            latest,
            "a stored version must seed the next SDK"
        );

        // A pinned builder neither reads nor writes the store.
        let pinned = user_builder()
            .with_version(floor)
            .expect("floor is a valid version")
            .build()
            .expect("build");
        assert_eq!(pinned.version(), floor, "withVersion must ignore the store");
    }

    /// A contract cached by one SDK is seeded into the next SDK built for the
    /// same network, without a fetch; removing it clears the store too.
    #[test]
    fn cached_contracts_persist_across_sdk_instances() {
        let ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let sdk = user_builder()
            .with_trusted_context(&ctx)
            .build()
            .expect("build");
        let contract = custom_contract(0x55, 2, sdk.inner_sdk().version());
        let id = contract.id();
        assert!(sdk.get_cached_contract(&id).is_none());
        sdk.cache_contract(contract);

        let next_ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let next = user_builder()
            .with_trusted_context(&next_ctx)
            .build()
            .expect("build");
        let seeded = next
            .get_cached_contract(&id)
            .expect("the next SDK must be seeded from the store");
        assert_eq!(seeded.version(), 2);

        assert!(next.remove_cached_contract(&id));
        let third_ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let third = user_builder()
            .with_trusted_context(&third_ctx)
            .build()
            .expect("build");
        assert!(
            third.get_cached_contract(&id).is_none(),
            "removal must reach the persisted store"
        );
    }

    /// Without a trusted context there is no cache to seed and nothing is
    /// persisted; a devnet builder caches in memory but never persists.
    #[test]
    fn contracts_are_not_persisted_without_a_context_or_on_devnets() {
        use dash_sdk::dpp::dashcore::Network;
        let sdk = user_builder().build().expect("build");
        sdk.cache_contract(custom_contract(0x66, 1, sdk.inner_sdk().version()));
        assert!(contract_store::load_all(
            Slot::trusted(Network::Testnet),
            sdk.inner_sdk().version()
        )
        .is_empty());

        let ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let devnet = WasmSdkBuilder::new_devnet()
            .with_trusted_context(&ctx)
            .build()
            .expect("build");
        devnet.cache_contract(custom_contract(0x77, 1, devnet.inner_sdk().version()));
        assert!(devnet
            .get_cached_contract(&Identifier::new([0x77; 32]))
            .is_some());
        assert!(contract_store::load_all(
            Slot::trusted(Network::Devnet),
            devnet.inner_sdk().version()
        )
        .is_empty());
    }

    /// A contract the app holds is seeded through the JS-facing entry point,
    /// lands in the cache and the store, and is a no-op without a trusted context.
    #[test]
    fn add_known_contract_seeds_cache_and_store() {
        let ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let sdk = user_builder()
            .with_trusted_context(&ctx)
            .build()
            .expect("build");
        let contract = custom_contract(0x99, 4, sdk.inner_sdk().version());
        let id = contract.id();
        assert!(sdk.add_known_contract_js(&DataContractWasm::from(contract)));
        assert_eq!(
            sdk.get_cached_contract(&id)
                .expect("seeded contract must be cached")
                .version(),
            4
        );
        let next_ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let next = user_builder()
            .with_trusted_context(&next_ctx)
            .build()
            .expect("build");
        assert!(
            next.get_cached_contract(&id).is_some(),
            "seeding must persist"
        );

        let bare = user_builder().build().expect("build");
        let other = custom_contract(0x9A, 1, bare.inner_sdk().version());
        assert!(!bare.add_known_contract_js(&DataContractWasm::from(other)));
    }

    /// A document stamped above the cached contract's version drops the
    /// cache entry and its persisted copy; older or unstamped documents do not.
    #[test]
    fn stale_contract_is_dropped_when_documents_outrun_it() {
        let ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let sdk = user_builder()
            .with_trusted_context(&ctx)
            .build()
            .expect("build");
        let contract = custom_contract(0x88, 2, sdk.inner_sdk().version());
        let id = contract.id();
        sdk.cache_contract(contract.clone());

        let current = Document::V0(dash_sdk::dpp::document::DocumentV0 {
            contract_version: Some(2),
            ..Default::default()
        });
        let newer = Document::V0(dash_sdk::dpp::document::DocumentV0 {
            contract_version: Some(3),
            ..Default::default()
        });

        assert!(!sdk.drop_stale_contract(&contract, [&current]));
        assert!(sdk.get_cached_contract(&id).is_some());

        assert!(sdk.drop_stale_contract(&contract, [&current, &newer]));
        assert!(sdk.get_cached_contract(&id).is_none());
        let next_ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let next = user_builder()
            .with_trusted_context(&next_ctx)
            .build()
            .expect("build");
        assert!(
            next.get_cached_contract(&id).is_none(),
            "a stale entry must not come back on the next load"
        );
    }

    fn assert_stale_query_preserves_newer_persistence(
        id_byte: u8,
        memory_version: Option<u32>,
        persisted_version: u32,
        observed_version: u32,
    ) {
        let ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let sdk = user_builder()
            .with_trusted_context(&ctx)
            .build()
            .expect("build");
        let snapshot = custom_contract(id_byte, 1, sdk.inner_sdk().version());
        let id = snapshot.id();
        if let Some(version) = memory_version {
            let mut memory = snapshot.clone();
            memory.set_version(version);
            ctx.add_known_contract(memory);
        }
        let mut durable = snapshot.clone();
        durable.set_version(persisted_version);
        contract_store::store(
            Slot::trusted(Network::Testnet),
            &durable,
            sdk.inner_sdk().version(),
        );
        let document = Document::V0(dash_sdk::dpp::document::DocumentV0 {
            contract_version: Some(observed_version),
            ..Default::default()
        });

        assert!(sdk.drop_stale_contract(&snapshot, [&document]));
        assert_eq!(
            sdk.get_cached_contract(&id)
                .map(|contract| contract.version()),
            memory_version.filter(|version| *version >= observed_version),
            "memory is evaluated independently against the observed document version"
        );
        assert_eq!(
            contract_store::load_all(Slot::trusted(Network::Testnet), sdk.inner_sdk().version())
                .iter()
                .find(|contract| contract.id() == id)
                .expect("a durable body covering the observed version must survive")
                .version(),
            persisted_version
        );
    }

    #[test]
    fn should_preserve_newer_persistence_when_stale_query_memory_is_older() {
        assert_stale_query_preserves_newer_persistence(0xB0, Some(1), 2, 2);
    }

    #[test]
    fn should_preserve_newer_persistence_when_stale_query_memory_is_absent() {
        assert_stale_query_preserves_newer_persistence(0xB1, None, 2, 2);
    }

    #[test]
    fn should_evaluate_query_memory_and_persistence_freshness_independently() {
        assert_stale_query_preserves_newer_persistence(0xB2, Some(2), 3, 2);
        assert_stale_query_preserves_newer_persistence(0xB3, Some(2), 3, 3);
    }

    #[test]
    fn should_evict_contracts_below_the_highest_stamp_in_either_document_order() {
        for (offset, versions) in [[2, 3], [3, 2]].into_iter().enumerate() {
            let ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
            let sdk = user_builder()
                .with_trusted_context(&ctx)
                .build()
                .expect("build");
            let snapshot = custom_contract(0xB4 + offset as u8, 1, sdk.inner_sdk().version());
            let mut cached = snapshot.clone();
            cached.set_version(2);
            sdk.cache_contract(cached);
            let documents = versions.map(|version| {
                Document::V0(dash_sdk::dpp::document::DocumentV0 {
                    contract_version: Some(version),
                    ..Default::default()
                })
            });

            assert!(sdk.drop_stale_contract(&snapshot, &documents));
            assert!(sdk.get_cached_contract(&snapshot.id()).is_none());
            assert!(contract_store::load_all(
                Slot::trusted(Network::Testnet),
                sdk.inner_sdk().version()
            )
            .iter()
            .all(|contract| contract.id() != snapshot.id()));
        }
    }

    #[test]
    fn should_keep_cache_when_documents_do_not_outrun_the_query_snapshot() {
        let ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let sdk = user_builder()
            .with_trusted_context(&ctx)
            .build()
            .expect("build");
        let snapshot = custom_contract(0xB6, 2, sdk.inner_sdk().version());
        sdk.cache_contract(snapshot.clone());
        for versions in [vec![], vec![None], vec![Some(1), None], vec![Some(2)]] {
            let documents: Vec<_> = versions
                .into_iter()
                .map(|version| {
                    Document::V0(dash_sdk::dpp::document::DocumentV0 {
                        contract_version: version,
                        ..Default::default()
                    })
                })
                .collect();
            assert!(!sdk.drop_stale_contract(&snapshot, &documents));
            assert_eq!(
                sdk.get_cached_contract(&snapshot.id())
                    .expect("memory")
                    .version(),
                2
            );
            assert!(contract_store::load_all(
                Slot::trusted(Network::Testnet),
                sdk.inner_sdk().version()
            )
            .contains(&snapshot));
        }
    }

    /// Repro of the bug behind the fix: a user calling
    /// `withAddresses([...]).withTrustedContext(ctx)` must keep their
    /// explicit addresses, not get them silently replaced by discovered
    /// masternodes from the trusted context.
    #[test]
    fn with_trusted_context_preserves_user_addresses() {
        let ctx = WasmTrustedContext::for_testing(vec![
            parse(DISCOVERED_ADDR_1),
            parse(DISCOVERED_ADDR_2),
        ]);

        let sdk = user_builder()
            .with_trusted_context(&ctx)
            .build()
            .expect("build should succeed with explicit addresses + trusted context");

        let addrs = sdk_addresses(&sdk);

        assert_eq!(
            addrs.len(),
            2,
            "user addresses must be preserved (got {:?})",
            addrs
        );
        assert!(
            addrs.iter().any(|a| a.contains("203.0.113.10")),
            "missing first user address in {:?}",
            addrs
        );
        assert!(
            addrs.iter().any(|a| a.contains("203.0.113.11")),
            "missing second user address in {:?}",
            addrs
        );
        assert!(
            !addrs.iter().any(|a| a.contains("198.51.100")),
            "discovered address must not leak in: {:?}",
            addrs
        );
    }

    /// Counterpart: a preset builder + trusted context with discovered
    /// addresses must adopt the discovered list. This guards against an
    /// over-correction that would always preserve the preset defaults.
    #[test]
    fn with_trusted_context_replaces_preset_addresses() {
        let ctx = WasmTrustedContext::for_testing(vec![
            parse(DISCOVERED_ADDR_1),
            parse(DISCOVERED_ADDR_2),
        ]);

        let sdk = WasmSdkBuilder::new_testnet()
            .with_trusted_context(&ctx)
            .build()
            .expect("build should succeed for preset + trusted context");

        let addrs = sdk_addresses(&sdk);

        assert_eq!(
            addrs.len(),
            2,
            "preset addresses should be replaced by the two discovered ones (got {:?})",
            addrs
        );
        assert!(
            addrs.iter().all(|a| a.contains("198.51.100")),
            "preset addresses must be replaced by discovered ones: {:?}",
            addrs
        );
    }

    /// A trusted context with no discovered addresses should never wipe
    /// the existing address list, regardless of where it came from.
    #[test]
    fn with_trusted_context_no_discovered_keeps_existing_addresses() {
        let ctx = WasmTrustedContext::for_testing(vec![]);
        let sdk = user_builder()
            .with_trusted_context(&ctx)
            .build()
            .expect("build should succeed");
        assert_eq!(sdk.address_list().ban_info().len(), 2);
    }

    /// Flag must survive chaining *through* withTrustedContext as well —
    /// later builder steps must still see has_user_addresses=true.
    #[test]
    fn with_trusted_context_propagates_user_addresses_flag() {
        let ctx = WasmTrustedContext::for_testing(vec![parse(DISCOVERED_ADDR_1)]);
        let b = user_builder().with_trusted_context(&ctx);
        assert!(b.has_user_addresses());
    }

    /// A verified context discovers no addresses: a preset builder keeps its
    /// preset list and an explicit one keeps the caller's.
    #[test]
    fn should_keep_the_builders_addresses_with_a_verified_context() {
        let context = WasmVerifiedContext::testnet(None).expect("embedded testnet context");

        let preset = WasmSdkBuilder::new_testnet()
            .with_verified_context(&context)
            .build()
            .expect("build");
        let mut expected = sdk_addresses(&WasmSdkBuilder::new_testnet().build().expect("build"));
        let mut got = sdk_addresses(&preset);
        expected.sort();
        got.sort();
        assert!(!got.is_empty());
        assert_eq!(got, expected);

        let explicit = user_builder().with_verified_context(&context);
        assert!(explicit.has_user_addresses());
        let addrs = sdk_addresses(&explicit.build().expect("build"));
        assert_eq!(addrs.len(), 2, "{addrs:?}");
        assert!(addrs.iter().all(|a| a.contains("203.0.113.1")), "{addrs:?}");
    }

    /// As with the Rust SDK's builder, the quorum context attached last is
    /// the one the SDK uses, whichever kind came before it.
    #[test]
    fn should_use_the_quorum_context_attached_last() {
        let trusted = WasmTrustedContext::for_testing(vec![]);
        let verified = WasmVerifiedContext::testnet(None).expect("embedded testnet context");

        let sdk = WasmSdkBuilder::new_testnet()
            .with_verified_context(&verified)
            .with_trusted_context(&trusted)
            .build()
            .expect("build");
        assert!(matches!(
            sdk.quorum_context(),
            Some(QuorumContext::Trusted(_))
        ));
        // Only the verified provider requires proofs.
        let provider = sdk.inner_sdk().context_provider().expect("a provider");
        assert!(!provider.requires_proofs());

        let sdk = WasmSdkBuilder::new_testnet()
            .with_trusted_context(&trusted)
            .with_verified_context(&verified)
            .build()
            .expect("build");
        assert!(matches!(
            sdk.quorum_context(),
            Some(QuorumContext::Verified(_))
        ));
        let provider = sdk.inner_sdk().context_provider().expect("a provider");
        assert!(provider.requires_proofs());
    }

    /// A context proves the quorums of its own network only, so the Rust SDK
    /// refuses to build with one for another network instead of failing every
    /// proof later; the builder reports its error.
    #[test]
    fn should_refuse_a_verified_context_of_another_network() {
        let mainnet = WasmVerifiedContext::mainnet(None).expect("embedded mainnet context");
        for builder in [
            WasmSdkBuilder::new_testnet(),
            WasmSdkBuilder::new_local(),
            WasmSdkBuilder::new_with_addresses(vec![USER_ADDR_1.to_string()], "devnet".into())
                .expect("devnet builder"),
        ] {
            let error = builder
                .with_verified_context(&mainnet)
                .build()
                .err()
                .expect("another network is refused");
            assert_eq!(error.kind(), WasmSdkErrorKind::Config);
            assert!(error.message().contains("Mainnet"), "{}", error.message());
        }
        WasmSdkBuilder::new_mainnet()
            .with_verified_context(&mainnet)
            .build()
            .expect("the same network is accepted");
    }

    /// Turning proofs off would leave a verified context nothing to verify,
    /// and let unproved contracts into the verified store, so the Rust SDK
    /// refuses it in either order of the two calls.
    #[test]
    fn should_refuse_to_build_a_verified_sdk_without_proofs() {
        let context = WasmVerifiedContext::testnet(None).expect("embedded testnet context");
        let before = WasmSdkBuilder::new_testnet()
            .with_proofs(false)
            .with_verified_context(&context);
        let after = WasmSdkBuilder::new_testnet()
            .with_verified_context(&context)
            .with_proofs(false);
        for builder in [before, after] {
            let error = builder.build().err().expect("refused");
            assert_eq!(error.kind(), WasmSdkErrorKind::Config);
            assert!(
                error.message().contains("requires proofs"),
                "{}",
                error.message()
            );
        }
        WasmSdkBuilder::new_testnet()
            .with_proofs(false)
            .with_proofs(true)
            .with_verified_context(&context)
            .build()
            .expect("proofs turned back on");
    }

    /// Contracts a trusted SDK saved were proved with keys the quorum service
    /// vouched for, so a verified SDK neither seeds its cache from them nor
    /// saves into their store.
    #[test]
    fn should_keep_a_verified_sdks_contracts_apart_from_a_trusted_ones() {
        let trusted_sdk = WasmSdkBuilder::new_testnet()
            .with_trusted_context(&WasmTrustedContext::for_testing(vec![]))
            .build()
            .expect("build");
        let from_trusted = custom_contract(0x61, 1, trusted_sdk.inner_sdk().version());
        assert!(trusted_sdk.add_known_contract_js(&DataContractWasm::from(from_trusted.clone())));

        let verified = WasmVerifiedContext::testnet(None).expect("embedded testnet context");
        let verified_sdk = WasmSdkBuilder::new_testnet()
            .with_verified_context(&verified)
            .build()
            .expect("build");
        assert!(
            verified_sdk
                .get_cached_contract(&from_trusted.id())
                .is_none(),
            "a trusted session's contract must not seed a verified context"
        );

        let from_verified = custom_contract(0x62, 1, verified_sdk.inner_sdk().version());
        verified_sdk.cache_contract(from_verified.clone());
        let next_trusted = WasmSdkBuilder::new_testnet()
            .with_trusted_context(&WasmTrustedContext::for_testing(vec![]))
            .build()
            .expect("build");
        assert!(next_trusted
            .get_cached_contract(&from_verified.id())
            .is_none());
        let next_verified = WasmSdkBuilder::new_testnet()
            .with_verified_context(&WasmVerifiedContext::testnet(None).expect("context"))
            .build()
            .expect("build");
        assert_eq!(
            next_verified
                .get_cached_contract(&from_verified.id())
                .as_deref(),
            Some(&from_verified),
            "a verified SDK seeds from what verified SDKs saved"
        );
    }

    /// With a verified context attached, contracts the SDK learns are cached
    /// in that context, which also answers the proof verifier, and there are
    /// no quorum lists to refresh before a proof is checked.
    #[tokio::test]
    async fn should_cache_contracts_in_the_verified_context() {
        let verified = WasmVerifiedContext::testnet(None).expect("embedded testnet context");
        let sdk = WasmSdkBuilder::new_testnet()
            .with_verified_context(&verified)
            .build()
            .expect("build");
        let contract = custom_contract(0x5a, 1, sdk.inner_sdk().version());

        assert!(sdk.add_known_contract_js(&DataContractWasm::from(contract.clone())));

        assert_eq!(
            verified
                .provider()
                .get_known_contract(&contract.id())
                .as_deref(),
            Some(&contract),
            "the builder's clone shares the caller's cache"
        );
        let provider = sdk
            .inner_sdk()
            .context_provider()
            .expect("the verified context is the SDK's provider");
        assert_eq!(
            ContextProvider::get_data_contract(
                &provider,
                &contract.id(),
                sdk.inner_sdk().version(),
            )
            .expect("answers")
            .as_deref(),
            Some(&contract)
        );
        sdk.quorum_context()
            .expect("attached")
            .refresh_quorums()
            .await
            .expect("nothing to refresh");
        assert!(sdk.remove_cached_contract(&contract.id()));
        assert!(verified
            .provider()
            .get_known_contract(&contract.id())
            .is_none());
    }

    #[tokio::test]
    async fn refresh_contract_caches_a_missing_custom_contract() {
        let mut inner_sdk = Sdk::new_mock();
        let expected = custom_contract(0x44, 1, inner_sdk.version());
        let contract_id = expected.id();
        inner_sdk
            .mock()
            .expect_fetch(contract_id, Some(expected.clone()))
            .await
            .expect("mock contract response should be configured");

        let sdk =
            WasmSdk::new_for_testing(inner_sdk, Some(WasmTrustedContext::for_testing(vec![])));
        assert!(sdk.get_cached_contract(&contract_id).is_none());

        let refreshed = sdk
            .refresh_contract(contract_id)
            .await
            .expect("proved contract fetch should succeed");

        assert_eq!(refreshed, expected);
        assert_eq!(
            sdk.get_cached_contract(&contract_id)
                .expect("refreshed contract should be cached")
                .as_ref(),
            &expected,
        );
    }

    #[tokio::test]
    async fn refresh_contract_replaces_a_stale_cached_version() {
        let mut inner_sdk = Sdk::new_mock();
        let stale = custom_contract(0x55, 1, inner_sdk.version());
        let expected = custom_contract(0x55, 2, inner_sdk.version());
        let contract_id = expected.id();
        let context = WasmTrustedContext::for_testing(vec![]);
        context.add_known_contract(stale);

        inner_sdk
            .mock()
            .expect_fetch(contract_id, Some(expected.clone()))
            .await
            .expect("mock contract response should be configured");

        let sdk = WasmSdk::new_for_testing(inner_sdk, Some(context));
        let refreshed = sdk
            .refresh_contract(contract_id)
            .await
            .expect("proved contract refresh should succeed");

        assert_eq!(refreshed.version(), 2);
        assert_eq!(
            sdk.get_cached_contract(&contract_id)
                .expect("latest contract should replace stale cache")
                .version(),
            2,
        );
    }

    #[tokio::test]
    async fn refresh_contract_propagates_proved_absence() {
        let contract_id = dash_sdk::platform::Identifier::new([0x66; 32]);
        let mut inner_sdk = Sdk::new_mock();
        inner_sdk
            .mock()
            .expect_fetch(contract_id, None as Option<DataContract>)
            .await
            .expect("mock absence response should be configured");

        let sdk =
            WasmSdk::new_for_testing(inner_sdk, Some(WasmTrustedContext::for_testing(vec![])));

        assert!(sdk.refresh_contract(contract_id).await.is_err());
        assert!(sdk.get_cached_contract(&contract_id).is_none());
    }

    #[tokio::test]
    async fn refresh_contract_propagates_fetch_errors() {
        let contract_id = dash_sdk::platform::Identifier::new([0x77; 32]);
        let sdk = WasmSdk::new_for_testing(
            Sdk::new_mock(),
            Some(WasmTrustedContext::for_testing(vec![])),
        );

        assert!(sdk.refresh_contract(contract_id).await.is_err());
        assert!(sdk.get_cached_contract(&contract_id).is_none());
    }

    /// The single-flight contract: two misses for one id while nothing
    /// is cached start ONE fetch, both receive its result, and the
    /// registration is gone once it settles. The fetch is gated on a
    /// channel the test holds, so both arrivals are observably in flight
    /// together regardless of how fast a real fetch would resolve.
    #[tokio::test]
    async fn concurrent_cache_misses_share_one_in_flight_fetch() {
        use std::cell::Cell;

        let sdk = WasmSdk::new_for_testing(
            Sdk::new_mock(),
            Some(WasmTrustedContext::for_testing(vec![])),
        );
        let expected = custom_contract(0x88, 1, sdk.sdk.version());
        let contract_id = expected.id();

        let (release, gate) = futures::channel::oneshot::channel::<()>();
        let gate = gate.shared();
        let fetches_started = Rc::new(Cell::new(0usize));
        let make_fetch = |contract: DataContract| {
            let gate = gate.clone();
            let fetches_started = Rc::clone(&fetches_started);
            move || {
                fetches_started.set(fetches_started.get() + 1);
                async move {
                    gate.await.expect("the test releases the gate");
                    Ok(contract)
                }
            }
        };

        let mut first =
            Box::pin(sdk.join_or_start_contract_fetch(contract_id, make_fetch(expected.clone())));
        let mut second =
            Box::pin(sdk.join_or_start_contract_fetch(contract_id, make_fetch(expected.clone())));

        assert!(futures::poll!(first.as_mut()).is_pending());
        assert!(futures::poll!(second.as_mut()).is_pending());
        assert_eq!(
            fetches_started.get(),
            1,
            "the second miss must join the in-flight fetch, not start its own"
        );
        assert_eq!(sdk.inflight_contract_fetch_count(), 1);

        release.send(()).expect("both waiters are alive");
        let (first, second) = futures::join!(first, second);
        assert_eq!(first.expect("first waiter"), expected);
        assert_eq!(second.expect("second waiter"), expected);
        assert_eq!(
            sdk.inflight_contract_fetch_count(),
            0,
            "a settled fetch deregisters itself"
        );
    }

    /// A miss arriving AFTER the shared fetch settled must find the cache
    /// the fetch seeded, not start a second fetch: `get_or_fetch_contract`
    /// checks the cache before consulting the in-flight registry.
    #[tokio::test]
    async fn a_miss_after_the_shared_fetch_settles_is_served_from_the_cache() {
        let mut inner_sdk = Sdk::new_mock();
        let expected = custom_contract(0x99, 1, inner_sdk.version());
        let contract_id = expected.id();
        inner_sdk
            .mock()
            .expect_fetch(contract_id, Some(expected.clone()))
            .await
            .expect("mock contract response should be configured");
        let sdk =
            WasmSdk::new_for_testing(inner_sdk, Some(WasmTrustedContext::for_testing(vec![])));

        let fetched = sdk
            .get_or_fetch_contract(contract_id)
            .await
            .expect("the first miss fetches");
        assert_eq!(fetched, expected);
        assert_eq!(sdk.inflight_contract_fetch_count(), 0);

        // Nothing is registered, so a fetch here could only come from a
        // cache miss — and the cache was seeded by the fetch above.
        assert!(sdk.get_cached_contract(&contract_id).is_some());
        let again = sdk
            .get_or_fetch_contract(contract_id)
            .await
            .expect("served from the cache");
        assert_eq!(again, expected);
    }
}
