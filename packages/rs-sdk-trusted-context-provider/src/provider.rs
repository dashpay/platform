use crate::error::{with_causes, TrustedContextProviderError};
use crate::get_quorum_base_url;
use crate::local::LocalContextResolver;
use crate::quorum_refresh::{
    contained, sleep, FetchedQuorums, QuorumRefreshes, QUORUM_LIST_REQUEST_TIMEOUT,
};
use crate::system_contracts::is_inactive_system_contract;
use crate::types::{PreviousQuorumsResponse, QuorumData, QuorumsResponse};

use arc_swap::ArcSwap;
use dash_context_provider::{
    is_platform_quorum_type, platform_activation_height, ContextProvider, ContextProviderError,
    QuorumKeyFuture, QuorumKeySource,
};
use dpp::bls::PublicKey;
use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
// QuorumHash is just [u8; 32]
type QuorumHash = [u8; 32];
use dpp::dashcore::sml::llmq_type::network::NetworkLLMQExt;
use dpp::dashcore::Network;
use dpp::data_contract::TokenConfiguration;
use dpp::version::PlatformVersion;

use futures::future::{BoxFuture, FutureExt};
use lru::LruCache;
use reqwest::Client;
use serde::Deserialize;
#[cfg(test)]
use std::cell::RefCell;
use std::error::Error as StdError;
#[cfg(all(
    not(target_arch = "wasm32"),
    not(any(target_os = "ios", target_os = "android"))
))]
use std::net::ToSocketAddrs;
use std::num::NonZeroUsize;
#[cfg(test)]
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{debug, info};
use url::Url;

#[cfg(target_arch = "wasm32")]
const WASM_HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(test)]
type QuorumInsertGate = (SyncSender<()>, Receiver<()>);

#[cfg(test)]
thread_local! {
    static QUORUM_INSERT_GATE: RefCell<Option<QuorumInsertGate>> = const { RefCell::new(None) };
}

/// A trusted HTTP-based context provider that fetches quorum information
/// from trusted HTTP endpoints instead of requiring Core RPC access.
#[derive(Clone)]
pub struct TrustedHttpContextProvider {
    network: Network,
    client: Client,
    base_url: String,

    /// Cache for current quorums
    current_quorums_cache: Arc<Mutex<LruCache<QuorumHash, QuorumData>>>,

    /// Cache for previous quorums
    previous_quorums_cache: Arc<Mutex<LruCache<QuorumHash, QuorumData>>>,

    /// Last fetched current quorums data
    last_current_quorums: Arc<ArcSwap<Option<QuorumsResponse>>>,

    /// Last fetched previous quorums data
    last_previous_quorums: Arc<ArcSwap<Option<PreviousQuorumsResponse>>>,

    /// Optional fallback provider for data contracts and token configurations
    fallback_provider: Option<Arc<dyn ContextProvider>>,

    /// Known contracts, token configurations and system contracts, shared by
    /// clones and by whoever holds [`Self::local_resolver`].
    local: Arc<LocalContextResolver>,

    /// Whether to refetch quorums if not found in cache
    refetch_if_not_found: bool,

    /// The latest refresh of the quorum lists, shared by clones so that misses
    /// on any of them share it.
    quorum_refreshes: Arc<QuorumRefreshes>,
}

#[derive(Debug, Deserialize)]
struct MasternodeEntry {
    address: String,
    status: String,
    #[serde(rename = "versionCheck")]
    version_check: Option<String>,
    #[serde(rename = "platformHTTPPort")]
    platform_http_port: Option<u16>,
}

#[derive(Debug, Deserialize)]
struct MasternodeDiscoveryResponse {
    success: bool,
    data: Vec<MasternodeEntry>,
}

impl TrustedHttpContextProvider {
    /// Build a GET request for a trusted endpoint.
    ///
    /// Every request to `base_url` goes through here. On wasm32 the client
    /// carries no timeout, because `ClientBuilder::timeout` is unavailable
    /// there, so each request sets its own; a slow or hung endpoint would
    /// otherwise block the caller forever. Cached responses are bypassed so a
    /// rotated quorum or a changed masternode list is actually observed.
    fn http_request(&self, url: &str) -> reqwest::RequestBuilder {
        let request = self.client.get(url);

        #[cfg(target_arch = "wasm32")]
        let request = request
            .timeout(WASM_HTTP_REQUEST_TIMEOUT)
            .fetch_cache_no_store();

        request
    }

    /// Build a GET request for one of the quorum lists. Proof verification
    /// waits on these when it meets a quorum newer than the caches, so they
    /// get a short timeout on every target, where the native client's other
    /// requests wait 30 s.
    fn quorum_list_request(&self, url: &str) -> reqwest::RequestBuilder {
        self.http_request(url).timeout(QUORUM_LIST_REQUEST_TIMEOUT)
    }

    /// Verify that a URL's domain resolves
    #[cfg(all(
        not(target_arch = "wasm32"),
        not(any(target_os = "ios", target_os = "android"))
    ))]
    fn verify_domain_resolves(url: &str) -> Result<(), TrustedContextProviderError> {
        let parsed_url = Url::parse(url).map_err(|e| {
            TrustedContextProviderError::NetworkError(format!("Invalid URL: {}", e))
        })?;

        let host = parsed_url.host_str().ok_or_else(|| {
            TrustedContextProviderError::NetworkError("URL has no host".to_string())
        })?;

        let port = parsed_url.port_or_known_default().ok_or_else(|| {
            TrustedContextProviderError::NetworkError(
                "Unknown URL scheme and no port specified".to_string(),
            )
        })?;

        // Try to resolve the domain
        let addr = format!("{}:{}", host, port);
        match addr.to_socket_addrs() {
            Ok(mut addrs) => {
                if addrs.next().is_none() {
                    return Err(TrustedContextProviderError::NetworkError(format!(
                        "Domain '{}' does not resolve to any IP addresses",
                        host
                    )));
                }
                debug!("Domain '{}' resolves successfully", host);
                Ok(())
            }
            Err(e) => Err(TrustedContextProviderError::NetworkError(format!(
                "Failed to resolve domain '{}': {}",
                host, e
            ))),
        }
    }

    /// Create a new trusted HTTP context provider with default URLs
    pub fn new(
        network: Network,
        devnet_name: Option<String>,
        cache_size: NonZeroUsize,
    ) -> Result<Self, TrustedContextProviderError> {
        let base_url = get_quorum_base_url(network, devnet_name.as_deref())?;
        Self::new_with_url(network, base_url, cache_size)
    }

    /// Create a new trusted HTTP context provider with a custom URL
    pub fn new_with_url(
        network: Network,
        base_url: String,
        cache_size: NonZeroUsize,
    ) -> Result<Self, TrustedContextProviderError> {
        // The base URL is the SDK's root of trust for proof verification
        // (quorum public keys) and network connectivity (discovered masternode
        // addresses). For production networks (mainnet/testnet) there is no
        // legitimate plaintext workflow — HTTPS is deployed — so refuse to
        // hand a non-TLS quorum URL to the SDK. Devnet/Regtest keep the
        // plaintext escape hatch (early-stage devnets without a cert yet,
        // local sidecars on loopback).
        if matches!(network, Network::Mainnet | Network::Testnet) {
            let parsed = Url::parse(&base_url).map_err(|e| {
                TrustedContextProviderError::NetworkError(format!("Invalid URL: {}", e))
            })?;
            if !parsed.scheme().eq_ignore_ascii_case("https") {
                return Err(TrustedContextProviderError::NetworkError(format!(
                    "Custom quorum URL for {:?} must use https://; got '{}'",
                    network, base_url
                )));
            }
        }

        // Verify the domain resolves before proceeding (skip on WASM and iOS)
        #[cfg(all(
            not(target_arch = "wasm32"),
            not(any(target_os = "ios", target_os = "android"))
        ))]
        Self::verify_domain_resolves(&base_url)?;

        #[cfg(target_arch = "wasm32")]
        let client = Client::builder().build()?;

        #[cfg(all(not(target_arch = "wasm32"), target_os = "ios"))]
        let client = {
            // iOS specific configuration
            Client::builder()
                .timeout(Duration::from_secs(30))
                .user_agent("DashSDK-iOS/1.0")
                .build()?
        };

        #[cfg(all(not(target_arch = "wasm32"), target_os = "android"))]
        let client = {
            // Android: no blocking DNS pre-check, platform-labelled UA
            Client::builder()
                .timeout(Duration::from_secs(30))
                .user_agent("DashSDK-Android/1.0")
                .build()?
        };

        #[cfg(all(
            not(target_arch = "wasm32"),
            not(any(target_os = "ios", target_os = "android"))
        ))]
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("DashSDK/1.0")
            .build()?;

        Ok(Self {
            network,
            client,
            base_url,
            current_quorums_cache: Arc::new(Mutex::new(LruCache::new(cache_size))),
            previous_quorums_cache: Arc::new(Mutex::new(LruCache::new(cache_size))),
            last_current_quorums: Arc::new(ArcSwap::new(Arc::new(None))),
            last_previous_quorums: Arc::new(ArcSwap::new(Arc::new(None))),
            fallback_provider: None,
            local: Arc::default(),
            refetch_if_not_found: true,
            quorum_refreshes: Arc::default(),
        })
    }

    /// Refuses a quorum of a type that does not sign Platform blocks on this provider's network.
    /// The quorum service lists the Platform quorums by their hash alone, so the type a response
    /// names is checked here. A devnet's nodes can be configured to sign with another type than
    /// the default one, so on a devnet a different type is only logged.
    fn refuse_other_quorum_type(&self, quorum_type: u32) -> Result<(), ContextProviderError> {
        if is_platform_quorum_type(self.network, quorum_type) {
            return Ok(());
        }
        let message = format!(
            "quorum type {quorum_type} does not sign Platform blocks on {} (expected {:?})",
            self.network,
            self.network.platform_type()
        );
        if self.network == Network::Devnet {
            debug!("{message}");
            return Ok(());
        }
        Err(ContextProviderError::InvalidQuorum(message))
    }

    /// Set a fallback provider for data contracts and token configurations
    pub fn with_fallback_provider<P: ContextProvider + 'static>(mut self, provider: P) -> Self {
        self.fallback_provider = Some(Arc::new(provider));
        self
    }

    /// Set known contracts that will be served immediately without fallback
    /// ([`Self::add_known_contracts`]).
    pub fn with_known_contracts(self, contracts: Vec<DataContract>) -> Self {
        self.add_known_contracts(contracts);
        self
    }

    /// Set whether to refetch quorums if not found in cache
    pub fn with_refetch_if_not_found(mut self, refetch: bool) -> Self {
        self.refetch_if_not_found = refetch;
        self
    }

    /// Add a data contract to the known contracts cache, unless it holds one of
    /// a higher version under the same id, which another operation promoted:
    /// an older contract restored from a saved cache does not replace it.
    pub fn add_known_contract(&self, contract: DataContract) {
        self.local.add_known_contract(contract);
    }

    /// Put a data contract in the known contracts cache in place of whatever it
    /// holds under its id, of any version: an explicit replacement by a holder
    /// that means it, such as one rolling back to a contract it bundles.
    /// [`Self::add_known_contract`] keeps a newer one instead.
    pub fn replace_known_contract(&self, contract: DataContract) {
        self.local.replace_known_contract(contract);
    }

    /// Insert a contract only when its version is strictly newer, returning
    /// the retained entry. Equal versions preserve the existing body.
    pub fn add_known_contract_if_newer(&self, contract: DataContract) -> Arc<DataContract> {
        self.local.add_known_contract_if_newer(contract)
    }

    /// Get a data contract from the known contracts cache
    /// Returns None if the contract is not in the cache
    pub fn get_known_contract(&self, id: &Identifier) -> Option<Arc<DataContract>> {
        self.local.get_known_contract(id)
    }

    /// Remove a data contract from the known contracts cache
    /// Returns true if the contract was present and removed, false otherwise
    pub fn remove_known_contract(&self, id: &Identifier) -> bool {
        self.local.remove_known_contract(id)
    }

    /// Add multiple data contracts to the known contracts cache, each as
    /// [`Self::add_known_contract`] adds one.
    pub fn add_known_contracts(&self, contracts: Vec<DataContract>) {
        self.local.add_known_contracts(contracts);
    }

    /// Add a token configuration to the known token configurations cache
    pub fn add_known_token_configuration(&self, token_id: Identifier, config: TokenConfiguration) {
        self.local.add_known_token_configuration(token_id, config);
    }

    /// Add multiple token configurations to the known token configurations cache
    pub fn add_known_token_configurations(&self, configs: Vec<(Identifier, TokenConfiguration)>) {
        self.local.add_known_token_configurations(configs);
    }

    /// The contracts and token configurations this provider serves without a
    /// network. The returned resolver shares this provider's caches.
    pub fn local_resolver(&self) -> Arc<LocalContextResolver> {
        Arc::clone(&self.local)
    }

    /// Update the quorum caches by fetching current and previous quorums.
    ///
    /// The two requests are issued concurrently: each is a full round trip to
    /// the quorum service and neither depends on the other, so awaiting them
    /// back to back only added a round trip to every SDK boot. The first
    /// failure wins and the other request is dropped.
    pub async fn update_quorum_caches(&self) -> Result<(), TrustedContextProviderError> {
        let (current, previous) =
            futures::try_join!(self.fetch_current_quorums(), self.fetch_previous_quorums())?;

        // The caches are already updated by the fetch methods
        debug!(
            "Successfully updated quorum caches with {} current and {} previous quorums",
            current.data.len(),
            previous.data.quorums.len()
        );

        Ok(())
    }

    /// Refresh current and previous quorum caches independently.
    ///
    /// Both endpoints are requested concurrently and both are awaited, so a
    /// failure from one does not prevent usable data from the other from
    /// reaching the caches. A refresh always starts, and quorum key fetches
    /// that come in while it runs wait for it instead of starting their own.
    pub async fn refresh_quorum_caches(&self) -> Result<(), TrustedContextProviderError> {
        let fetched = self.quorum_refreshes.start(self.start_refresh()).await;
        let current_error = fetched.current.as_ref().err();
        let previous_error = fetched.previous.as_ref().err();

        match (current_error, previous_error) {
            (None, None) => Ok(()),
            (Some(error), None) => Err(TrustedContextProviderError::NetworkError(format!(
                "Failed to refresh current quorums: {}",
                error
            ))),
            (None, Some(error)) => Err(TrustedContextProviderError::NetworkError(format!(
                "Failed to refresh previous quorums: {}",
                error
            ))),
            (Some(current_error), Some(previous_error)) => {
                Err(TrustedContextProviderError::NetworkError(format!(
                    "Failed to refresh current quorums: {}; failed to refresh previous quorums: {}",
                    current_error, previous_error
                )))
            }
        }
    }

    /// A copy of this provider that shares its caches and HTTP client but not
    /// its latest refresh. A published refresh runs on one of these: a refresh
    /// holding the provider itself would be held by the provider, so an
    /// abandoned refresh would keep the provider alive.
    fn detached(&self) -> Self {
        Self {
            quorum_refreshes: Arc::default(),
            ..self.clone()
        }
    }

    /// A refresh of both quorum lists that does nothing until it is polled.
    fn start_refresh(&self) -> BoxFuture<'static, FetchedQuorums> {
        let source = self.detached();
        contained(move || async move { source.fetch_quorum_lists().await }).boxed()
    }

    /// Fetch both quorum lists concurrently. The fetches fill the caches.
    async fn fetch_quorum_lists(&self) -> FetchedQuorums {
        let (current, previous) =
            futures::join!(self.fetch_current_quorums(), self.fetch_previous_quorums());
        let fetched = FetchedQuorums {
            current: current
                .map(|response| response.data)
                .map_err(|error| with_causes(&error)),
            previous: previous
                .map(|response| response.data.quorums)
                .map_err(|error| with_causes(&error)),
        };
        if let Some(reason) = fetched.incomplete() {
            tracing::warn!(%reason, "quorum list refresh is incomplete");
        }
        fetched
    }

    /// The cached quorum with this hash, from either cache.
    fn cached_quorum(&self, quorum_hash: &QuorumHash) -> Option<QuorumData> {
        [&self.current_quorums_cache, &self.previous_quorums_cache]
            .into_iter()
            .find_map(|cache| {
                cache
                    .lock()
                    .ok()
                    .and_then(|mut cache| cache.get(quorum_hash).cloned())
            })
    }

    /// The key of the quorum with this hash if `fetched` lists it. The quorum
    /// is put back into its cache, so the verification that follows finds it
    /// even if a long list pushed it out.
    fn listed_key(
        &self,
        fetched: &FetchedQuorums,
        quorum_hash: &QuorumHash,
    ) -> Result<Option<[u8; 48]>, ContextProviderError> {
        let mut first_error = None;
        let usable = fetched.matching(quorum_hash).find_map(|(quorum, current)| {
            match Self::parse_quorum_public_key(&quorum.key) {
                Ok(key) => Some((quorum, current, key)),
                Err(error) => {
                    first_error.get_or_insert(error);
                    None
                }
            }
        });
        let Some((quorum, current, key)) = usable else {
            return match first_error {
                Some(error) => Err(error),
                None => Ok(None),
            };
        };
        let cache = if current {
            &self.current_quorums_cache
        } else {
            &self.previous_quorums_cache
        };
        if let Ok(mut cache) = cache.lock() {
            cache.put(*quorum_hash, quorum.clone());
        }
        #[cfg(test)]
        QUORUM_INSERT_GATE.with(|gate| {
            if let Some((inserted, release)) = gate.borrow().as_ref() {
                inserted.send(()).expect("report destination insertion");
                release
                    .recv_timeout(Duration::from_secs(5))
                    .expect("release cache cleanup after both insertions");
            }
        });
        // Remove unusable entries that could shadow the repaired key, but
        // keep usable duplicates so overlapping repairs cannot erase both.
        let other_cache = if current {
            &self.previous_quorums_cache
        } else {
            &self.current_quorums_cache
        };
        if let Ok(mut cache) = other_cache.lock() {
            if cache
                .peek(quorum_hash)
                .is_some_and(|quorum| Self::parse_quorum_public_key(&quorum.key).is_err())
            {
                cache.pop(quorum_hash);
            }
        }
        info!(
            quorum_hash = %hex::encode(quorum_hash),
            "fetched the key of a quorum newer than the cache"
        );
        Ok(Some(key))
    }

    /// See [`ContextProvider::fetch_quorum_public_key`]. `seen` is the latest
    /// refresh generation when the SDK asked, which was after the response
    /// naming the quorum arrived.
    async fn fetch_missing_quorum_key(
        &self,
        quorum_hash: QuorumHash,
        seen: u64,
    ) -> Result<Option<[u8; 48]>, ContextProviderError> {
        if let Some(quorum) = self.cached_quorum(&quorum_hash) {
            match Self::parse_quorum_public_key(&quorum.key) {
                Ok(key) => return Ok(Some(key)),
                Err(error) => debug!(
                    quorum_hash = %hex::encode(quorum_hash),
                    %error,
                    "cached quorum key is unusable; checking the trusted source"
                ),
            }
        }

        let (refresh, generation) = self
            .quorum_refreshes
            .latest_or_start(|| self.start_refresh());
        let mut fetched = refresh.await;
        if let Some(key) = self.listed_key(&fetched, &quorum_hash)? {
            return Ok(Some(key));
        }

        if generation <= seen {
            // The joined refresh started before the response arrived, so its
            // lists may predate the quorum the response was signed with. Only
            // a newer refresh can show the quorum is absent; if one may not
            // start yet, wait until it may.
            fetched = loop {
                match self
                    .quorum_refreshes
                    .newer_than(seen, || self.start_refresh())
                {
                    Ok(refresh) => break refresh.await,
                    Err(wait) => sleep(wait).await,
                }
            };
            if let Some(key) = self.listed_key(&fetched, &quorum_hash)? {
                return Ok(Some(key));
            }
        }

        match fetched.incomplete() {
            None => {
                debug!(
                    quorum_hash = %hex::encode(quorum_hash),
                    "quorum is in neither freshly fetched list"
                );
                Ok(None)
            }
            Some(reason) => Err(ContextProviderError::QuorumSourceUnavailable(reason)),
        }
    }

    /// Get the total number of quorums in both caches
    pub fn get_cached_quorum_count(&self) -> usize {
        let current_count = self
            .current_quorums_cache
            .lock()
            .map(|cache| cache.len())
            .unwrap_or(0);

        let previous_count = self
            .previous_quorums_cache
            .lock()
            .map(|cache| cache.len())
            .unwrap_or(0);

        current_count + previous_count
    }

    /// Fetch DAPI HTTPS addresses from the masternode discovery endpoint
    pub async fn fetch_masternode_addresses(
        &self,
    ) -> Result<Vec<Url>, TrustedContextProviderError> {
        let url = format!("{}/masternodes", self.base_url);
        debug!(
            "Fetching masternode addresses from trusted resource: {}",
            url
        );

        let response = self.http_request(&url).send().await?;
        if !response.status().is_success() {
            return Err(TrustedContextProviderError::NetworkError(format!(
                "HTTP {} from {}",
                response.status(),
                url
            )));
        }

        let body = response.text().await?;
        let parsed: MasternodeDiscoveryResponse = serde_json::from_str(&body)?;

        if !parsed.success {
            return Err(TrustedContextProviderError::NetworkError(
                "Masternode discovery response indicated failure".to_string(),
            ));
        }

        let default_dapi_port = match self.network {
            Network::Mainnet => 443,
            Network::Testnet => 1443,
            _ => 443,
        };

        let mut addresses = Vec::new();
        for entry in parsed
            .data
            .into_iter()
            .filter(|m| m.status == "ENABLED" && m.version_check.as_deref() == Some("success"))
        {
            let host_port = entry.address;
            let host = host_port
                .rsplit_once(':')
                .map(|(h, _)| h)
                .unwrap_or(host_port.as_str());
            // Use platformHTTPPort from the entry if available, otherwise use network default
            let dapi_port = entry.platform_http_port.unwrap_or(default_dapi_port);
            let https_url = format!("https://{}:{}", host, dapi_port);
            let url = url::Url::parse(&https_url).map_err(|e| {
                TrustedContextProviderError::NetworkError(format!(
                    "Invalid masternode URL '{}': {}",
                    https_url, e
                ))
            })?;
            addresses.push(url);
        }

        if addresses.is_empty() {
            return Err(TrustedContextProviderError::NetworkError(
                "No eligible masternode addresses discovered".to_string(),
            ));
        }

        Ok(addresses)
    }

    /// Fetch current quorums from the HTTP endpoint
    pub async fn fetch_current_quorums(
        &self,
    ) -> Result<QuorumsResponse, TrustedContextProviderError> {
        let url = format!("{}/quorums", self.base_url);
        debug!("Fetching current quorums from: {}", url);

        let response = match self.quorum_list_request(&url).send().await {
            Ok(resp) => resp,
            Err(e) => {
                tracing::error!(error = ?e, url = %url, "HTTP request failed");
                if let Some(source) = e.source() {
                    tracing::error!(?source, "Error source");
                    if let Some(inner) = source.source() {
                        tracing::error!(?inner, "Inner error");
                    }
                }

                // Check for specific error types (connect detection not available across all reqwest versions)
                if e.is_timeout() {
                    tracing::error!("Request timeout");
                } else if e.is_request() {
                    tracing::error!("Error building the request");
                } else if e.is_body() {
                    tracing::error!("Error reading response body");
                } else if e.is_decode() {
                    tracing::error!("Error decoding response");
                }

                return Err(e.into());
            }
        };
        debug!("Received response with status: {}", response.status());

        if !response.status().is_success() {
            return Err(TrustedContextProviderError::NetworkError(format!(
                "HTTP {} from {}",
                response.status(),
                url
            )));
        }

        debug!("Parsing JSON response for current quorums");
        let quorums: QuorumsResponse = response.json().await?;
        if !quorums.success {
            return Err(TrustedContextProviderError::NetworkError(
                "Current quorum response indicated failure".to_string(),
            ));
        }
        debug!("Successfully parsed {} quorums", quorums.data.len());

        // Update cache
        self.last_current_quorums
            .store(Arc::new(Some(quorums.clone())));

        // Cache individual quorums
        if let Ok(mut cache) = self.current_quorums_cache.lock() {
            for quorum in &quorums.data {
                match hex::decode(&quorum.quorum_hash)
                    .ok()
                    .and_then(|bytes| bytes.try_into().ok())
                {
                    Some(hash) => {
                        cache.put(hash, quorum.clone());
                    }
                    None => {
                        debug!(
                            "Skipping invalid quorum hash '{}' for current quorums",
                            quorum.quorum_hash
                        );
                    }
                }
            }
        }

        Ok(quorums)
    }

    /// Fetch previous quorums from the HTTP endpoint
    pub async fn fetch_previous_quorums(
        &self,
    ) -> Result<PreviousQuorumsResponse, TrustedContextProviderError> {
        let url = format!("{}/previous", self.base_url);
        debug!("Fetching previous quorums from: {}", url);

        let response = self.quorum_list_request(&url).send().await?;
        debug!("Received response with status: {}", response.status());

        if !response.status().is_success() {
            return Err(TrustedContextProviderError::NetworkError(format!(
                "HTTP {} from {}",
                response.status(),
                url
            )));
        }

        debug!("Parsing JSON response for previous quorums");
        let quorums: PreviousQuorumsResponse = response.json().await?;
        if !quorums.success {
            return Err(TrustedContextProviderError::NetworkError(
                "Previous quorum response indicated failure".to_string(),
            ));
        }
        debug!(
            "Successfully parsed {} previous quorums",
            quorums.data.quorums.len()
        );

        // Update cache
        self.last_previous_quorums
            .store(Arc::new(Some(quorums.clone())));

        // Cache individual quorums
        if let Ok(mut cache) = self.previous_quorums_cache.lock() {
            for quorum in &quorums.data.quorums {
                match hex::decode(&quorum.quorum_hash)
                    .ok()
                    .and_then(|bytes| bytes.try_into().ok())
                {
                    Some(hash) => {
                        cache.put(hash, quorum.clone());
                    }
                    None => {
                        debug!(
                            "Skipping invalid quorum hash '{}' for previous quorums",
                            quorum.quorum_hash
                        );
                    }
                }
            }
        }

        Ok(quorums)
    }

    /// Fetch the quorum lists and look the quorum up in them, for the
    /// blocking lookup. The current list is fetched first and a usable key in
    /// it is used at once, so a slow previous list does not hold it up. As in
    /// `fetch_missing_quorum_key`, the quorum is absent, which the SDK holds
    /// against the node that alone names it, only when both lists arrived
    /// without it: a list that failed, or holds a hash that cannot be read,
    /// may hold the quorum, so the trusted source is at fault and no node is
    /// banned.
    async fn refetch_quorum_key(
        &self,
        quorum_hash: QuorumHash,
    ) -> Result<[u8; 48], ContextProviderError> {
        let current = self
            .fetch_current_quorums()
            .await
            .map(|response| response.data)
            .map_err(|error| with_causes(&error));
        let current_only = FetchedQuorums {
            current,
            previous: Ok(Vec::new()),
        };
        if let Ok(Some(key)) = self.listed_key(&current_only, &quorum_hash) {
            return Ok(key);
        }
        let previous = self
            .fetch_previous_quorums()
            .await
            .map(|response| response.data.quorums)
            .map_err(|error| with_causes(&error));
        let fetched = FetchedQuorums {
            current: current_only.current,
            previous,
        };
        match self.listed_key(&fetched, &quorum_hash)? {
            Some(key) => Ok(key),
            None => Err(match fetched.incomplete() {
                Some(reason) => ContextProviderError::QuorumSourceUnavailable(reason),
                None => ContextProviderError::InvalidQuorum(format!(
                    "quorum {} is in neither freshly fetched quorum list",
                    hex::encode(quorum_hash)
                )),
            }),
        }
    }

    /// Parse a BLS quorum public key from its hex representation.
    ///
    /// Accepts an optional `0x` prefix. An unusable key is a trusted-source
    /// failure, so the responding node is not blamed for it.
    fn parse_quorum_public_key(key: &str) -> Result<[u8; 48], ContextProviderError> {
        let pubkey_hex = key
            .strip_prefix("0x")
            .or_else(|| key.strip_prefix("0X"))
            .unwrap_or(key);
        let pubkey_bytes = hex::decode(pubkey_hex).map_err(|e| {
            ContextProviderError::QuorumSourceUnavailable(format!(
                "Invalid hex in public key: {}",
                e
            ))
        })?;

        if pubkey_bytes.len() != 48 {
            return Err(ContextProviderError::QuorumSourceUnavailable(format!(
                "Invalid public key length: {} bytes, expected 48",
                pubkey_bytes.len()
            )));
        }

        let public_key = PublicKey::try_from(pubkey_bytes.as_slice()).map_err(|error| {
            ContextProviderError::QuorumSourceUnavailable(format!(
                "Invalid BLS public key: {error}"
            ))
        })?;
        if public_key.is_identity() {
            return Err(ContextProviderError::QuorumSourceUnavailable(
                "BLS public key is the identity point".to_string(),
            ));
        }
        pubkey_bytes.try_into().map_err(|_| {
            ContextProviderError::QuorumSourceUnavailable(
                "Failed to convert public key to array".to_string(),
            )
        })
    }
}

impl ContextProvider for TrustedHttpContextProvider {
    /// Quorum keys come only from its own service; the fallback provider
    /// serves contracts and token configurations, which the revision does not
    /// cover, so adding or replacing a known contract does not move it.
    fn policy_revision(&self) -> Option<u64> {
        Some(0)
    }

    fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: QuorumHash,
        _core_chain_locked_height: CoreBlockHeight,
    ) -> Result<[u8; 48], ContextProviderError> {
        debug!(
            "get_quorum_public_key called for type {} hash {}",
            quorum_type,
            hex::encode(quorum_hash)
        );
        self.refuse_other_quorum_type(quorum_type)?;

        // Check current cache first
        if let Ok(mut cache) = self.current_quorums_cache.lock() {
            if let Some(quorum) = cache.get(&quorum_hash) {
                debug!("Found quorum in current cache");
                return Self::parse_quorum_public_key(&quorum.key);
            }
        }

        // Check previous cache
        if let Ok(mut cache) = self.previous_quorums_cache.lock() {
            if let Some(quorum) = cache.get(&quorum_hash) {
                debug!("Found quorum in previous cache");
                return Self::parse_quorum_public_key(&quorum.key);
            }
        }

        // If not in cache and refetch is disabled, return error
        if !self.refetch_if_not_found {
            return Err(ContextProviderError::InvalidQuorum(format!(
                "Quorum not found in cache for hash: {}",
                hex::encode(quorum_hash)
            )));
        }

        // This network refetch blocks the caller (proof verification) and
        // re-runs on every retry of the outer request, so record how long
        // it takes. `Instant` is unavailable on wasm32; those builds log
        // `elapsed_ms=None` rather than a fabricated duration.
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        #[cfg(not(target_arch = "wasm32"))]
        let elapsed_ms = move || Some(started.elapsed().as_millis() as u64);
        #[cfg(target_arch = "wasm32")]
        let elapsed_ms = || None::<u64>;

        tracing::debug!(
            quorum_type,
            quorum_hash = %hex::encode(quorum_hash),
            "quorum cache miss; blocking refetch of quorum lists"
        );

        let this = self.clone();
        let looked_up =
            dash_async::block_on(async move { this.refetch_quorum_key(quorum_hash).await })
                .map_err(|e| {
                    tracing::warn!(
                        quorum_type,
                        quorum_hash = %hex::encode(quorum_hash),
                        elapsed_ms = ?elapsed_ms(),
                        "quorum refetch failed to execute: {}", e
                    );
                    e
                })?;
        match &looked_up {
            Ok(_) => tracing::debug!(
                quorum_type,
                quorum_hash = %hex::encode(quorum_hash),
                elapsed_ms = ?elapsed_ms(),
                "quorum refetch succeeded"
            ),
            Err(error) => tracing::warn!(
                quorum_type,
                quorum_hash = %hex::encode(quorum_hash),
                elapsed_ms = ?elapsed_ms(),
                "quorum refetch failed: {}", error
            ),
        }
        looked_up
    }

    fn fetch_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: QuorumHash,
        _core_chain_locked_height: CoreBlockHeight,
    ) -> Option<QuorumKeyFuture> {
        if let Err(error) = self.refuse_other_quorum_type(quorum_type) {
            debug!("{error}");
            return None;
        }
        // With refetching on, `get_quorum_public_key` has already fetched on
        // this miss. It cannot on wasm32, where blocking is impossible.
        if self.refetch_if_not_found && !cfg!(target_arch = "wasm32") {
            return None;
        }
        let provider = self.clone();
        let seen = self.quorum_refreshes.generation();
        Some(Box::pin(async move {
            provider.fetch_missing_quorum_key(quorum_hash, seen).await
        }))
    }

    fn get_data_contract(
        &self,
        id: &Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        // A system contract not active yet is served under its id from no
        // source, the fallback provider included.
        if is_inactive_system_contract(id, platform_version) {
            return Ok(None);
        }

        // Known contracts first, then the system contracts.
        if let Some(contract) = self.local.data_contract(id, platform_version)? {
            return Ok(Some(contract));
        }

        // If not found in known contracts or system contracts, delegate to fallback provider if available
        if let Some(ref provider) = self.fallback_provider {
            provider.get_data_contract(id, platform_version)
        } else {
            // No fallback provider, return None
            Ok(None)
        }
    }

    /// Keeps a held contract of a higher version: a registration that waited
    /// on a fetch must not replace one another operation promoted meanwhile.
    fn register_data_contract(&self, contract: Arc<DataContract>) {
        self.local.add_known_data_contract(contract);
    }

    fn get_token_configuration(
        &self,
        token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        // First check known token configurations cache
        if let Some(config) = self.local.token_configuration(token_id) {
            return Ok(Some(config));
        }

        // Delegate to fallback provider if available
        if let Some(ref provider) = self.fallback_provider {
            provider.get_token_configuration(token_id)
        } else {
            // No fallback provider, return None
            Ok(None)
        }
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(platform_activation_height(self.network))
    }

    fn quorum_source(&self) -> Option<QuorumKeySource> {
        Some(QuorumKeySource::Trusted)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod tests {
    /// The token marketplace starts with `TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`, which no
    /// protocol version of this release reaches: the mock version with the marketplace.
    fn token_marketplace_version() -> &'static dpp::version::PlatformVersion {
        &platform_version::version::mocks::v6_test::TEST_PLATFORM_V6
    }

    use super::*;
    use crate::quorum_refresh::MIN_GAP;
    use dash_context_provider::ContextProviderMode;
    use data_contracts::SystemDataContract;
    use dpp::bls::SecretKey;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    fn quorum_key(seed: u8) -> [u8; 48] {
        SecretKey::from_ikm(&[seed; 32])
            .expect("32 bytes of keying material")
            .public_key()
            .to_bytes()
    }

    fn accept_before(listener: &TcpListener, deadline: Instant) -> TcpStream {
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // On BSD-derived systems an accepted socket inherits the
                    // listener's non-blocking mode, so reading the request
                    // could otherwise fail before the client has written it.
                    stream
                        .set_nonblocking(false)
                        .expect("make accepted quorum request blocking");
                    return stream;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept quorum request: {}", error),
            }
        }
    }

    fn current_response(hash: u8, key: u8) -> String {
        serde_json::json!({
            "success": true,
            "data": [{
                "quorum_hash": hex::encode([hash; 32]),
                "key": hex::encode(quorum_key(key)),
                "height": 1,
                "valid_members_count": 3
            }]
        })
        .to_string()
    }

    fn empty_current_response() -> String {
        serde_json::json!({
            "success": true,
            "data": []
        })
        .to_string()
    }

    fn previous_response(hash: u8, key: u8) -> String {
        serde_json::json!({
            "success": true,
            "data": {
                "height": 1,
                "quorums": [{
                    "quorum_hash": hex::encode([hash; 32]),
                    "key": hex::encode(quorum_key(key)),
                    "height": 1,
                    "valid_members_count": 3
                }]
            }
        })
        .to_string()
    }

    fn empty_previous_response() -> String {
        serde_json::json!({
            "success": true,
            "data": {
                "height": 1,
                "quorums": []
            }
        })
        .to_string()
    }

    /// Serve one response per entry, matched by request path rather than by
    /// arrival order: the current and previous quorum fetches run
    /// concurrently, so the order in which their connections land is not
    /// fixed. A request for a path with no pending entry fails the server
    /// thread, and `join()` on the returned handle surfaces that.
    fn spawn_http_responses(
        responses: Vec<(&str, u16, String)>,
    ) -> (String, thread::JoinHandle<()>) {
        spawn_http_server(responses, false)
    }

    /// Like `spawn_http_responses`, but accepts every expected connection
    /// before answering any of them. A client that issues the requests one
    /// after another never opens the second connection while the first is
    /// unanswered, so the accept deadline fires and the server thread panics,
    /// which drops the held connection and fails the client. Passing proves
    /// the requests were in flight at the same time.
    fn spawn_concurrent_http_responses(
        responses: Vec<(&str, u16, String)>,
    ) -> (String, thread::JoinHandle<()>) {
        spawn_http_server(responses, true)
    }

    fn spawn_http_server(
        responses: Vec<(&str, u16, String)>,
        accept_all_before_responding: bool,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock quorum endpoint");
        listener
            .set_nonblocking(true)
            .expect("make mock endpoint bounded");
        let address = listener.local_addr().expect("read mock endpoint address");
        let mut pending = responses
            .into_iter()
            .map(|(path, status, body)| (path.to_string(), status, body))
            .collect::<Vec<_>>();

        let handle = thread::spawn(move || {
            let mut held = Vec::new();
            while !pending.is_empty() {
                let mut stream = accept_before(&listener, Instant::now() + Duration::from_secs(5));
                let path = read_request_path(&stream);
                let index = pending
                    .iter()
                    .position(|(expected_path, _, _)| *expected_path == path)
                    .unwrap_or_else(|| panic!("unexpected quorum request path {path}"));
                let (_, status, body) = pending.remove(index);
                if accept_all_before_responding {
                    held.push((stream, status, body));
                } else {
                    write_response(&mut stream, status, &body);
                }
            }
            for (mut stream, status, body) in held {
                write_response(&mut stream, status, &body);
            }
        });

        (format!("http://{}", address), handle)
    }

    /// Read the request line and headers, returning the requested path.
    fn read_request_path(stream: &TcpStream) -> String {
        let mut reader = BufReader::new(stream.try_clone().expect("clone quorum request stream"));
        let mut request_line = String::new();
        reader
            .read_line(&mut request_line)
            .expect("read quorum request line");
        let path = request_line
            .split_whitespace()
            .nth(1)
            .expect("quorum request line must carry a path")
            .to_string();

        loop {
            let mut header = String::new();
            reader
                .read_line(&mut header)
                .expect("read quorum request header");
            if header == "\r\n" || header.is_empty() {
                break;
            }
        }

        path
    }

    fn write_response(stream: &mut TcpStream, status: u16, body: &str) {
        let reason = if status == 200 {
            "OK"
        } else {
            "Internal Server Error"
        };
        write!(
            stream,
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            status,
            reason,
            body.len(),
            body
        )
        .expect("write quorum response");
        stream.flush().expect("flush quorum response");
    }

    /// The type of the quorums that sign Platform blocks on a local network.
    const REGTEST_QUORUM_TYPE: u32 = 106;

    fn provider_for(base_url: String) -> TrustedHttpContextProvider {
        TrustedHttpContextProvider::new_with_url(
            Network::Regtest,
            base_url,
            NonZeroUsize::new(100).unwrap(),
        )
        .expect("construct mock trusted context provider")
        .with_refetch_if_not_found(false)
    }

    #[tokio::test]
    async fn should_give_no_key_to_a_quorum_type_that_signs_no_platform_blocks() {
        let provider = |network: Network, base_url: String| {
            let mut provider = provider_for(base_url);
            provider.network = network;
            provider
        };
        let endpoint = || {
            spawn_http_responses(vec![
                ("/quorums", 200, current_response(0x11, 0x41)),
                ("/previous", 200, previous_response(0x12, 0x42)),
            ])
        };
        for (network, platform, other) in [
            (Network::Mainnet, 4, 1),
            (Network::Testnet, 6, 4),
            (Network::Regtest, REGTEST_QUORUM_TYPE, 6),
        ] {
            let (base_url, server) = endpoint();
            let provider = provider(network, base_url);
            provider.refresh_quorum_caches().await.unwrap();
            server.join().unwrap();

            assert_eq!(
                provider
                    .get_quorum_public_key(platform, [0x11; 32], 1)
                    .unwrap(),
                quorum_key(0x41)
            );
            assert!(matches!(
                provider.get_quorum_public_key(other, [0x11; 32], 1),
                Err(ContextProviderError::InvalidQuorum(message))
                    if message.contains(&format!("quorum type {other} does not sign"))
            ));
            assert!(provider
                .fetch_quorum_public_key(other, [0x33; 32], 1)
                .is_none());
            assert!(provider
                .fetch_quorum_public_key(platform, [0x33; 32], 1)
                .is_some());
        }

        // A devnet can be configured to sign with another type
        let (base_url, server) = endpoint();
        let provider = provider(Network::Devnet, base_url);
        provider.refresh_quorum_caches().await.unwrap();
        server.join().unwrap();
        assert_eq!(
            provider.get_quorum_public_key(1, [0x11; 32], 1).unwrap(),
            quorum_key(0x41)
        );
    }

    #[tokio::test]
    async fn refresh_quorum_caches_makes_rotated_keys_available() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, previous_response(0x12, 0x42)),
        ]);
        let provider = provider_for(base_url);

        assert!(matches!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                .expect_err("rotated quorum must be absent before refresh"),
            ContextProviderError::InvalidQuorum(_)
        ));
        provider
            .refresh_quorum_caches()
            .await
            .expect("both quorum endpoints must refresh");
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                .expect("current quorum must be cached"),
            quorum_key(0x41)
        );
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x12; 32], 1)
                .expect("previous quorum must be cached"),
            quorum_key(0x42)
        );
        server.join().expect("mock quorum server must finish");
    }

    #[tokio::test]
    async fn update_quorum_caches_fetches_current_and_previous_concurrently() {
        let (base_url, server) = spawn_concurrent_http_responses(vec![
            ("/quorums", 200, current_response(0x51, 0x61)),
            ("/previous", 200, previous_response(0x52, 0x62)),
        ]);
        let provider = provider_for(base_url);

        provider
            .update_quorum_caches()
            .await
            .expect("both quorum endpoints must be fetched");

        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x51; 32], 1)
                .expect("current quorum must be cached"),
            quorum_key(0x61)
        );
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x52; 32], 1)
                .expect("previous quorum must be cached"),
            quorum_key(0x62)
        );
        server.join().expect("mock quorum server must finish");
    }

    #[tokio::test]
    async fn refresh_quorum_caches_fetches_current_and_previous_concurrently() {
        let (base_url, server) = spawn_concurrent_http_responses(vec![
            ("/quorums", 200, current_response(0x53, 0x63)),
            ("/previous", 200, previous_response(0x54, 0x64)),
        ]);
        let provider = provider_for(base_url);

        provider
            .refresh_quorum_caches()
            .await
            .expect("both quorum endpoints must refresh");

        assert_eq!(provider.get_cached_quorum_count(), 2);
        server.join().expect("mock quorum server must finish");
    }

    #[tokio::test]
    async fn refresh_quorum_caches_attempts_both_endpoints_after_partial_failure() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 500, "{}".to_string()),
            ("/previous", 200, previous_response(0x22, 0x42)),
        ]);
        let provider = provider_for(base_url);

        assert!(provider.refresh_quorum_caches().await.is_err());
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x22; 32], 1)
                .expect("previous quorum must be cached"),
            quorum_key(0x42)
        );
        server.join().expect("mock quorum server must finish");

        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x33, 0x43)),
            ("/previous", 500, "{}".to_string()),
        ]);
        let provider = provider_for(base_url);

        assert!(provider.refresh_quorum_caches().await.is_err());
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x33; 32], 1)
                .expect("current quorum must be cached"),
            quorum_key(0x43)
        );
        server.join().expect("mock quorum server must finish");
    }

    #[tokio::test]
    async fn refresh_quorum_caches_preserves_cached_keys_when_both_endpoints_fail() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 500, "{}".to_string()),
            ("/previous", 500, "{}".to_string()),
        ]);
        let provider = provider_for(base_url);
        provider.current_quorums_cache.lock().unwrap().put(
            [0x44; 32],
            QuorumData {
                quorum_hash: hex::encode([0x44; 32]),
                key: hex::encode(quorum_key(0x54)),
                height: 1,
                valid_members_count: 3,
            },
        );

        assert!(provider.refresh_quorum_caches().await.is_err());
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x44; 32], 1)
                .expect("known cached quorum must remain usable"),
            quorum_key(0x54)
        );
        assert!(matches!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x45; 32], 1)
                .expect_err("unknown quorum must remain rejected"),
            ContextProviderError::InvalidQuorum(_)
        ));
        server.join().expect("mock quorum server must finish");
    }

    #[tokio::test]
    async fn unsuccessful_quorum_response_does_not_populate_cache() {
        let failed_current = serde_json::json!({
            "success": false,
            "data": [{
                "quorum_hash": hex::encode([0x55; 32]),
                "key": hex::encode(quorum_key(0x65)),
                "height": 1,
                "valid_members_count": 3
            }]
        })
        .to_string();
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, failed_current),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);

        assert!(provider.refresh_quorum_caches().await.is_err());
        assert!(matches!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x55; 32], 1)
                .expect_err("unsuccessful response must not populate cache"),
            ContextProviderError::InvalidQuorum(_)
        ));
        server.join().expect("mock quorum server must finish");

        let failed_previous = serde_json::json!({
            "success": false,
            "data": {
                "height": 1,
                "quorums": [{
                    "quorum_hash": hex::encode([0x56; 32]),
                    "key": hex::encode(quorum_key(0x76)),
                    "height": 1,
                    "valid_members_count": 3
                }]
            }
        })
        .to_string();
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, empty_current_response()),
            ("/previous", 200, failed_previous),
        ]);
        let provider = provider_for(base_url);
        provider.previous_quorums_cache.lock().unwrap().put(
            [0x56; 32],
            QuorumData {
                quorum_hash: hex::encode([0x56; 32]),
                key: hex::encode(quorum_key(0x66)),
                height: 1,
                valid_members_count: 3,
            },
        );

        assert!(provider.refresh_quorum_caches().await.is_err());
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x56; 32], 1)
                .expect("unsuccessful response must not overwrite cached quorum"),
            quorum_key(0x66)
        );
        server.join().expect("mock quorum server must finish");
    }

    #[tokio::test]
    async fn successful_empty_refresh_preserves_cached_keys() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, empty_current_response()),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);
        provider.current_quorums_cache.lock().unwrap().put(
            [0x57; 32],
            QuorumData {
                quorum_hash: hex::encode([0x57; 32]),
                key: hex::encode(quorum_key(0x67)),
                height: 1,
                valid_members_count: 3,
            },
        );

        provider
            .refresh_quorum_caches()
            .await
            .expect("successful empty responses are valid refreshes");
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x57; 32], 1)
                .expect("empty refresh must not clear cached quorum"),
            quorum_key(0x67)
        );
        server.join().expect("mock quorum server must finish");
    }

    /// Ask the provider for a quorum key it is missing, as the SDK does after
    /// proof verification failed on it.
    async fn fetch_missing(
        provider: &TrustedHttpContextProvider,
        quorum_hash: u8,
    ) -> Result<Option<[u8; 48]>, ContextProviderError> {
        provider
            .fetch_quorum_public_key(REGTEST_QUORUM_TYPE, [quorum_hash; 32], 1)
            .expect("a provider that cannot refetch synchronously must fetch asynchronously")
            .await
    }

    async fn assert_uninterpretable_hash_is_source_unavailable(invalid_hash: &str) {
        for current in [true, false] {
            let malformed = if current {
                current_response(0x11, 0x41)
            } else {
                previous_response(0x11, 0x41)
            }
            .replace(&hex::encode([0x11; 32]), invalid_hash);
            let (current_list, previous_list) = if current {
                (malformed, empty_previous_response())
            } else {
                (empty_current_response(), malformed)
            };
            let (base_url, server) = spawn_http_responses(vec![
                ("/quorums", 200, current_list),
                ("/previous", 200, previous_list),
            ]);
            let provider = provider_for(base_url);

            let fetched = fetch_missing(&provider, 0x11).await;
            assert!(
                matches!(
                    &fetched,
                    Err(ContextProviderError::QuorumSourceUnavailable(reason))
                        if reason.contains(invalid_hash) && reason.contains("invalid quorum hash")
                ),
                "an uninterpretable trusted hash cannot establish absence: {fetched:?}"
            );
            server.join().expect("mock quorum server must finish");
        }
    }

    /// HTTP success cannot establish absence when a record's hash is not hex.
    #[tokio::test]
    async fn should_treat_invalid_hex_quorum_hashes_as_an_incomplete_source() {
        assert_uninterpretable_hash_is_source_unavailable("zz").await;
    }

    /// A wrong-length trusted hash leaves the quorum source unavailable,
    /// rather than establishing that the requested quorum is absent.
    #[tokio::test]
    async fn should_treat_wrong_length_quorum_hashes_as_an_incomplete_source() {
        assert_uninterpretable_hash_is_source_unavailable("11").await;
    }

    /// Semantic incompleteness prevents absence, but a usable positive match
    /// still supplies the requested key from either list.
    #[tokio::test]
    async fn should_use_a_valid_match_beside_an_uninterpretable_quorum_hash() {
        for invalid_hash in ["zz", "11"] {
            for malformed_current in [true, false] {
                for usable_current in [true, false] {
                    let mut current: serde_json::Value =
                        serde_json::from_str(&empty_current_response()).unwrap();
                    let mut previous: serde_json::Value =
                        serde_json::from_str(&empty_previous_response()).unwrap();
                    let malformed: serde_json::Value = serde_json::from_str(
                        &current_response(0x22, 0x42)
                            .replace(&hex::encode([0x22; 32]), invalid_hash),
                    )
                    .unwrap();
                    let usable: serde_json::Value =
                        serde_json::from_str(&current_response(0x11, 0x41)).unwrap();
                    for (entry, is_current) in [
                        (malformed["data"][0].clone(), malformed_current),
                        (usable["data"][0].clone(), usable_current),
                    ] {
                        let list = if is_current {
                            &mut current["data"]
                        } else {
                            &mut previous["data"]["quorums"]
                        };
                        list.as_array_mut().unwrap().push(entry);
                    }
                    let (base_url, server) = spawn_http_responses(vec![
                        ("/quorums", 200, current.to_string()),
                        ("/previous", 200, previous.to_string()),
                    ]);
                    let provider = provider_for(base_url);

                    assert_eq!(
                        fetch_missing(&provider, 0x11)
                            .await
                            .expect("a usable positive match survives an incomplete list"),
                        Some(quorum_key(0x41))
                    );
                    assert_eq!(
                        provider
                            .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                            .unwrap(),
                        quorum_key(0x41)
                    );
                    server.join().expect("mock quorum server must finish");
                }
            }
        }
    }

    #[tokio::test]
    async fn should_reject_an_invalid_bls_key_from_the_trusted_source() {
        let (base_url, server) = spawn_http_responses(vec![
            (
                "/quorums",
                200,
                current_response(0x11, 0).replace(&hex::encode(quorum_key(0)), &"00".repeat(48)),
            ),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);

        let fetched = fetch_missing(&provider, 0x11).await;
        assert!(
            matches!(
                fetched,
                Err(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "an unusable source key must not be reported as fetched: {fetched:?}"
        );
        let cached = provider.get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1);
        assert!(
            matches!(
                cached,
                Err(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "a cached unusable key is still a source failure: {cached:?}"
        );
        server.join().expect("mock quorum server must finish");
    }

    /// The identity point is a well-formed key that verifies nothing, so it
    /// is refused like a malformed one.
    #[tokio::test]
    async fn should_reject_an_identity_point_bls_key_from_the_trusted_source() {
        let identity = format!("c0{}", "00".repeat(47));
        let (base_url, server) = spawn_http_responses(vec![
            (
                "/quorums",
                200,
                current_response(0x11, 0).replace(&hex::encode(quorum_key(0)), &identity),
            ),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);

        let fetched = fetch_missing(&provider, 0x11).await;
        assert!(
            matches!(
                fetched,
                Err(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "the identity point must not be reported as a fetched quorum key: {fetched:?}"
        );
        let cached = provider.get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1);
        assert!(
            matches!(
                cached,
                Err(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "a cached identity point is still a source failure: {cached:?}"
        );
        server.join().expect("mock quorum server must finish");
    }

    #[tokio::test]
    async fn should_recover_a_malformed_cached_key_after_the_source_is_repaired() {
        let malformed = current_response(0x11, 0x41).replace(&hex::encode(quorum_key(0x41)), "zz");
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, malformed),
            ("/previous", 200, empty_previous_response()),
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);

        assert!(matches!(
            fetch_missing(&provider, 0x11).await,
            Err(ContextProviderError::QuorumSourceUnavailable(_))
        ));
        let generation = provider.quorum_refreshes.generation();
        assert!(matches!(
            fetch_missing(&provider, 0x11).await,
            Err(ContextProviderError::QuorumSourceUnavailable(_))
        ));
        assert_eq!(provider.quorum_refreshes.generation(), generation);

        provider.quorum_refreshes.age_latest(MIN_GAP);
        assert_eq!(
            fetch_missing(&provider, 0x11)
                .await
                .expect("a repaired source restores reads on the same provider"),
            Some(quorum_key(0x41))
        );
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                .unwrap(),
            quorum_key(0x41)
        );
        server.join().expect("mock quorum server must finish");
    }

    #[tokio::test]
    async fn should_recover_when_the_previous_list_repairs_a_malformed_current_key() {
        let malformed = current_response(0x11, 0x41).replace(&hex::encode(quorum_key(0x41)), "zz");
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, malformed),
            ("/previous", 200, empty_previous_response()),
            ("/quorums", 200, empty_current_response()),
            ("/previous", 200, previous_response(0x11, 0x41)),
        ]);
        let provider = provider_for(base_url);
        assert!(matches!(
            fetch_missing(&provider, 0x11).await,
            Err(ContextProviderError::QuorumSourceUnavailable(_))
        ));
        provider.quorum_refreshes.age_latest(MIN_GAP);

        assert_eq!(
            fetch_missing(&provider, 0x11)
                .await
                .expect("the previous list repaired the key"),
            Some(quorum_key(0x41))
        );
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                .expect("the repaired key must not be shadowed"),
            quorum_key(0x41)
        );
        server.join().expect("mock quorum server must finish");
    }

    /// An unusable current-list match must not hide a usable previous-list
    /// key, and the repaired cache must serve synchronous verification.
    #[tokio::test]
    async fn should_use_a_valid_previous_key_when_the_current_list_overlaps_with_a_malformed_key() {
        let malformed = current_response(0x11, 0x41).replace(&hex::encode(quorum_key(0x41)), "zz");
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, malformed),
            ("/previous", 200, previous_response(0x11, 0x41)),
        ]);
        let provider = provider_for(base_url);

        assert_eq!(
            fetch_missing(&provider, 0x11)
                .await
                .expect("the overlapping previous list supplies a usable key"),
            Some(quorum_key(0x41))
        );
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                .expect("the malformed current entry must not shadow the usable key"),
            quorum_key(0x41)
        );
        server.join().expect("mock quorum server must finish");
    }

    /// Concurrent opposite-list repairs must retain a usable cached key
    /// after both callers report successful acquisition.
    #[test]
    fn should_keep_a_fetched_key_during_opposite_list_cache_repairs() {
        let provider = provider_for("http://127.0.0.1:1".to_string());
        let (inserted, insertions) = mpsc::sync_channel(2);
        let quorum = QuorumData {
            quorum_hash: hex::encode([0x11; 32]),
            key: hex::encode(quorum_key(0x41)),
            height: 1,
            valid_members_count: 3,
        };
        let workers: Vec<_> = [true, false]
            .into_iter()
            .map(|current| {
                let provider = provider.clone();
                let inserted = inserted.clone();
                let (release, cleanup) = mpsc::sync_channel(1);
                let quorum = quorum.clone();
                let worker = thread::spawn(move || {
                    QUORUM_INSERT_GATE.with(|slot| {
                        *slot.borrow_mut() = Some((inserted, cleanup));
                    });
                    let fetched = FetchedQuorums {
                        current: Ok(if current {
                            vec![quorum.clone()]
                        } else {
                            vec![]
                        }),
                        previous: Ok(if current { vec![] } else { vec![quorum] }),
                    };
                    provider
                        .listed_key(&fetched, &[0x11; 32])
                        .expect("the opposite-list snapshot supplies a usable key")
                });
                (release, worker)
            })
            .collect();
        drop(inserted);
        for _ in 0..2 {
            insertions
                .recv_timeout(Duration::from_secs(5))
                .expect("both workers must insert before either cleans up");
        }
        for (release, _) in &workers {
            release.send(()).expect("release cache repair cleanup");
        }
        for (_, worker) in workers {
            assert_eq!(
                worker.join().expect("cache repair worker finishes"),
                Some(quorum_key(0x41))
            );
        }
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                .expect("opposite-list repairs must not erase both usable entries"),
            quorum_key(0x41)
        );
    }

    /// A provider built without synchronous refetching, as wasm builds it,
    /// must still recover a key newer than its prefetch: otherwise every proof
    /// signed by a quorum formed after the prefetch fails until the page
    /// reloads.
    #[tokio::test]
    async fn should_fetch_a_quorum_key_newer_than_the_cache() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);

        assert_eq!(
            fetch_missing(&provider, 0x11)
                .await
                .expect("the quorum service lists the key"),
            Some(quorum_key(0x41))
        );
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                .expect("the fetched key must serve the second verification"),
            quorum_key(0x41)
        );
        server.join().expect("mock quorum server must finish");
    }

    /// Every request meets a new quorum at about the same time, and clones of
    /// the provider serve them all. They must share one round trip to the
    /// quorum service. The server answers exactly one pair of requests, so a
    /// miss that started its own refresh would fail.
    #[tokio::test]
    async fn should_share_one_refresh_between_concurrent_misses() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);
        let clone = provider.clone();

        let misses = (0..8).map(|i| {
            let provider = if i % 2 == 0 { &provider } else { &clone };
            fetch_missing(provider, 0x11)
        });
        for result in futures::future::join_all(misses).await {
            assert_eq!(
                result.expect("every miss must get the key"),
                Some(quorum_key(0x41))
            );
        }
        server.join().expect("mock quorum server must finish");
    }

    /// "Absent" is what gets a node banned, so the provider says it only when
    /// both lists arrived and neither names the quorum.
    #[tokio::test]
    async fn should_report_a_quorum_absent_only_when_both_lists_lack_it() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, previous_response(0x12, 0x42)),
        ]);
        let provider = provider_for(base_url);

        assert_eq!(
            fetch_missing(&provider, 0x99)
                .await
                .expect("both lists arrived"),
            None
        );
        server.join().expect("mock quorum server must finish");
    }

    /// When a list fails, the provider cannot tell whether the quorum exists,
    /// so it must not say "absent" and get an honest node banned for the
    /// quorum service's outage. A key the arrived list does hold is still
    /// returned.
    #[tokio::test]
    async fn should_not_report_a_quorum_absent_when_a_list_failed() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 500, "{}".to_string()),
            ("/previous", 200, previous_response(0x22, 0x42)),
        ]);
        let provider = provider_for(base_url);

        let (missing, listed) = futures::join!(
            fetch_missing(&provider, 0x99),
            fetch_missing(&provider, 0x22)
        );
        assert!(
            matches!(
                missing,
                Err(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "got {missing:?}"
        );
        assert_eq!(
            listed.expect("the arrived list holds the key"),
            Some(quorum_key(0x42))
        );
        server.join().expect("mock quorum server must finish");
    }

    /// The start-up prefetch and misses that arrive while it runs share one
    /// round trip.
    #[tokio::test]
    async fn should_let_misses_join_an_explicit_refresh() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);

        let (refreshed, fetched) = futures::join!(
            provider.refresh_quorum_caches(),
            fetch_missing(&provider, 0x11)
        );
        refreshed.expect("explicit refresh must succeed");
        assert_eq!(
            fetched.expect("the miss must get the key"),
            Some(quorum_key(0x41))
        );
        server.join().expect("mock quorum server must finish");
    }

    /// "Absent" gets a node banned, so it may only come from lists fetched
    /// after the response arrived. A refresh that started before the miss may
    /// predate the quorum: the miss waits until a new refresh may start and
    /// looks again, so a quorum listed meanwhile is found.
    #[tokio::test]
    async fn should_look_again_with_a_newer_refresh_when_an_older_one_lacks_the_quorum() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, empty_previous_response()),
            ("/quorums", 200, current_response(0x99, 0x49)),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);
        provider
            .refresh_quorum_caches()
            .await
            .expect("the first lists arrive");

        assert_eq!(
            fetch_missing(&provider, 0x99)
                .await
                .expect("a newer refresh answers"),
            Some(quorum_key(0x49))
        );
        server.join().expect("mock quorum server must finish");
    }

    /// A quorum that does not exist is absent from a refresh newer than the
    /// response, so the node that named it is held to account, after exactly
    /// one new refresh.
    #[tokio::test]
    async fn should_judge_a_quorum_absent_from_a_refresh_newer_than_the_response() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, empty_previous_response()),
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);
        provider
            .refresh_quorum_caches()
            .await
            .expect("the first lists arrive");
        provider.quorum_refreshes.age_latest(MIN_GAP);

        assert_eq!(
            fetch_missing(&provider, 0x99)
                .await
                .expect("both lists arrived"),
            None
        );
        server.join().expect("mock quorum server must finish");
    }

    /// While the quorum service fails, misses do not hammer it: a miss within
    /// the gap reuses the failed refresh, and only a refresh newer than the
    /// response, once the gap has passed, may answer it.
    #[tokio::test]
    async fn should_not_refresh_again_within_the_gap_after_a_failed_refresh() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 500, "{}".to_string()),
            ("/previous", 500, "{}".to_string()),
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);

        let failed = fetch_missing(&provider, 0x11).await;
        assert!(
            matches!(failed, Err(ContextProviderError::QuorumSourceUnavailable(ref reason)) if reason.contains("500")),
            "got {failed:?}"
        );
        assert_eq!(
            fetch_missing(&provider, 0x11)
                .await
                .expect("the service recovered"),
            Some(quorum_key(0x41))
        );
        server.join().expect("mock quorum server must finish");
    }

    /// A refresh that every waiter abandoned must not keep the provider alive.
    #[tokio::test]
    async fn should_not_let_an_abandoned_refresh_hold_the_provider() {
        let provider = provider_for("http://127.0.0.1:1".to_string());
        let mut fetch = Box::pin(fetch_missing(&provider, 0x11));
        assert!(futures::poll!(&mut fetch).is_pending());
        drop(fetch);

        assert_eq!(Arc::strong_count(&provider.quorum_refreshes), 1);
    }

    /// An explicit refresh is asked for because the caller wants lists as of
    /// now, so it never reuses an earlier one.
    #[tokio::test]
    async fn should_always_start_an_explicit_refresh() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, empty_current_response()),
            ("/previous", 200, empty_previous_response()),
            ("/quorums", 200, empty_current_response()),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = provider_for(base_url);

        for _ in 0..2 {
            provider
                .refresh_quorum_caches()
                .await
                .expect("each refresh fetches both lists");
        }
        server.join().expect("mock quorum server must finish");
    }

    /// A provider that refetches the quorum lists, blocking, on a cache miss.
    fn refetching_provider_for(base_url: String) -> TrustedHttpContextProvider {
        TrustedHttpContextProvider::new_with_url(
            Network::Regtest,
            base_url,
            NonZeroUsize::new(100).unwrap(),
        )
        .expect("construct mock trusted context provider")
    }

    /// A quorum service that answers 500 cannot show that a quorum is absent:
    /// the blocking lookup must not report the quorum invalid, which bans the
    /// node that named it, for the service's outage.
    #[test]
    fn should_not_blame_the_node_when_the_quorum_service_fails_a_refetch() {
        for failing in [
            vec![
                ("/quorums", 500, "{}".to_string()),
                ("/previous", 200, empty_previous_response()),
            ],
            vec![
                ("/quorums", 200, empty_current_response()),
                ("/previous", 500, "{}".to_string()),
            ],
            vec![
                ("/quorums", 500, "{}".to_string()),
                ("/previous", 500, "{}".to_string()),
            ],
        ] {
            let (base_url, server) = spawn_http_responses(failing);
            let provider = refetching_provider_for(base_url);

            let looked_up = provider.get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x99; 32], 1);
            assert!(
                matches!(looked_up, Err(ContextProviderError::QuorumSourceUnavailable(ref reason)) if reason.contains("500")),
                "got {looked_up:?}"
            );
            server.join().expect("mock quorum server must finish");
        }
    }

    /// An unreachable quorum service is the source's failure too, as a timeout
    /// or a name that does not resolve would be.
    #[test]
    fn should_not_blame_the_node_when_the_quorum_service_is_unreachable() {
        let provider = refetching_provider_for("http://127.0.0.1:1".to_string());

        let looked_up = provider.get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x99; 32], 1);
        assert!(
            matches!(
                looked_up,
                Err(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "got {looked_up:?}"
        );
    }

    /// Only both lists arriving without the quorum show it does not exist,
    /// and then the node that named it is at fault.
    #[test]
    fn should_report_a_quorum_invalid_when_both_refetched_lists_lack_it() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, current_response(0x11, 0x41)),
            ("/previous", 200, previous_response(0x12, 0x42)),
        ]);
        let provider = refetching_provider_for(base_url);

        let looked_up = provider.get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x99; 32], 1);
        assert!(
            matches!(looked_up, Err(ContextProviderError::InvalidQuorum(_))),
            "got {looked_up:?}"
        );
        server.join().expect("mock quorum server must finish");
    }

    /// A list holding a hash that cannot be read may hold the quorum, so an
    /// unknown quorum is the source's failure, not the node's.
    #[test]
    fn should_not_blame_the_node_when_a_refetched_list_has_an_unreadable_hash() {
        let unreadable = serde_json::json!({
            "success": true,
            "data": [{
                "quorum_hash": "not hex",
                "key": hex::encode(quorum_key(0x41)),
                "height": 1,
                "valid_members_count": 3
            }]
        })
        .to_string();
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 200, unreadable),
            ("/previous", 200, empty_previous_response()),
        ]);
        let provider = refetching_provider_for(base_url);

        let looked_up = provider.get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x99; 32], 1);
        assert!(
            matches!(
                looked_up,
                Err(ContextProviderError::QuorumSourceUnavailable(_))
            ),
            "got {looked_up:?}"
        );
        server.join().expect("mock quorum server must finish");
    }

    /// A key in the current list is used without fetching the previous list,
    /// which a slow or failing service would hold up: the mock serves only
    /// `/quorums` and fails a request for any other path.
    #[test]
    fn should_use_a_current_key_without_fetching_the_previous_list() {
        let (base_url, server) =
            spawn_http_responses(vec![("/quorums", 200, current_response(0x11, 0x41))]);
        let provider = refetching_provider_for(base_url);

        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
                .expect("the current list holds the key"),
            quorum_key(0x41)
        );
        server.join().expect("mock quorum server must finish");
    }

    /// A key the arrived list holds is used though the other list failed, and
    /// it is cached for the next lookup.
    #[test]
    fn should_use_a_refetched_key_beside_a_failed_list() {
        let (base_url, server) = spawn_http_responses(vec![
            ("/quorums", 500, "{}".to_string()),
            ("/previous", 200, previous_response(0x22, 0x42)),
        ]);
        let provider = refetching_provider_for(base_url);

        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x22; 32], 1)
                .expect("the previous list holds the key"),
            quorum_key(0x42)
        );
        server.join().expect("mock quorum server must finish");
        assert_eq!(
            provider
                .get_quorum_public_key(REGTEST_QUORUM_TYPE, [0x22; 32], 1)
                .expect("now cached"),
            quorum_key(0x42)
        );
    }

    /// With synchronous refetching on, `get_quorum_public_key` has already
    /// fetched on the miss, so an asynchronous fetch would only repeat it.
    #[test]
    fn should_not_fetch_asynchronously_when_the_lookup_refetches() {
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Regtest,
            "http://127.0.0.1:1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .expect("construct trusted context provider");

        assert!(provider
            .fetch_quorum_public_key(REGTEST_QUORUM_TYPE, [0x11; 32], 1)
            .is_none());
    }

    #[test]
    fn test_get_quorum_base_url() {
        assert_eq!(
            get_quorum_base_url(Network::Mainnet, None).unwrap(),
            "https://quorums.mainnet.networks.dash.org"
        );

        assert_eq!(
            get_quorum_base_url(Network::Testnet, None).unwrap(),
            "https://quorums.testnet.networks.dash.org"
        );

        assert_eq!(
            get_quorum_base_url(Network::Devnet, Some("example")).unwrap(),
            "https://quorums.example.networks.dash.org"
        );
    }

    #[test]
    fn test_devnet_without_name_returns_error() {
        let result = get_quorum_base_url(Network::Devnet, None);
        assert!(result.is_err());
        assert!(matches!(
            result.unwrap_err(),
            TrustedContextProviderError::InvalidDevnetName(_)
        ));
    }

    #[test]
    fn test_regtest_returns_error() {
        let result = get_quorum_base_url(Network::Regtest, None);
        assert!(result.is_err());
        assert!(matches!(
            result.unwrap_err(),
            TrustedContextProviderError::UnsupportedNetwork(_)
        ));
    }

    #[test]
    fn test_invalid_devnet_names() {
        // Empty name
        let result = get_quorum_base_url(Network::Devnet, Some(""));
        assert!(result.is_err());

        // Name with special characters
        let result = get_quorum_base_url(Network::Devnet, Some("test@name"));
        assert!(result.is_err());

        // Name starting with hyphen
        let result = get_quorum_base_url(Network::Devnet, Some("-test"));
        assert!(result.is_err());

        // Name ending with hyphen
        let result = get_quorum_base_url(Network::Devnet, Some("test-"));
        assert!(result.is_err());

        // Valid names should work
        assert!(get_quorum_base_url(Network::Devnet, Some("test")).is_ok());
        assert!(get_quorum_base_url(Network::Devnet, Some("test-123")).is_ok());
        assert!(get_quorum_base_url(Network::Devnet, Some("TEST123")).is_ok());
    }

    #[test]
    fn test_new_with_url_rejects_plaintext_for_production_networks() {
        // Mainnet and testnet have HTTPS deployed; reject plaintext URLs to
        // prevent silently weakening the trust root via a typo or misconfig.
        // Mixed-case scheme must also be rejected (case-insensitive match).
        for url in ["http://example.com", "HTTP://example.com"] {
            for network in [Network::Mainnet, Network::Testnet] {
                let result = TrustedHttpContextProvider::new_with_url(
                    network,
                    url.to_string(),
                    NonZeroUsize::new(10).unwrap(),
                );
                match result {
                    Ok(_) => panic!("expected {} to be rejected for {:?}", url, network),
                    Err(e) => {
                        let msg = e.to_string();
                        assert!(
                            msg.contains("must use https://"),
                            "expected HTTPS-gate error for {:?} + {}, got: {}",
                            network,
                            url,
                            msg
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_new_with_url_does_not_reject_https_on_production_networks() {
        // Positive path: an HTTPS URL must not trip the new HTTPS gate.
        // The constructor may still fail downstream (DNS, on non-wasm/non-iOS
        // builds), but if so the error must NOT be the HTTPS-gate variant.
        // Mixed-case `HTTPS://` must also be accepted by the gate.
        for url in [
            "https://example.com",
            "HTTPS://example.com",
            "https://example.com:8443/sub/path",
        ] {
            for network in [Network::Mainnet, Network::Testnet] {
                let result = TrustedHttpContextProvider::new_with_url(
                    network,
                    url.to_string(),
                    NonZeroUsize::new(10).unwrap(),
                );
                if let Err(e) = result {
                    let msg = e.to_string();
                    assert!(
                        !msg.contains("must use https://"),
                        "HTTPS gate incorrectly rejected {} for {:?}: {}",
                        url,
                        network,
                        msg
                    );
                }
            }
        }
    }

    #[test]
    fn test_new_with_url_does_not_reject_plaintext_on_devnet_or_regtest() {
        // Positive path: plaintext stays acceptable for devnet/regtest (early
        // devnets without certs, loopback sidecars). The HTTPS gate must not
        // contribute to any failure here.
        for network in [Network::Devnet, Network::Regtest] {
            let result = TrustedHttpContextProvider::new_with_url(
                network,
                "http://127.0.0.1:22444".to_string(),
                NonZeroUsize::new(10).unwrap(),
            );
            if let Err(e) = result {
                let msg = e.to_string();
                assert!(
                    !msg.contains("must use https://"),
                    "HTTPS gate incorrectly rejected http:// for {:?}: {}",
                    network,
                    msg
                );
            }
        }
    }

    #[test]
    fn test_reserved_devnet_names_rejected() {
        // Names that would alias non-devnet quorum hostnames must be rejected.
        for reserved in ["mainnet", "testnet", "devnet", "local", "regtest"] {
            assert!(
                matches!(
                    get_quorum_base_url(Network::Devnet, Some(reserved)),
                    Err(TrustedContextProviderError::InvalidDevnetName(_))
                ),
                "expected '{}' to be rejected as a reserved devnet name",
                reserved
            );
        }
        // Case-insensitive: uppercase variants must also be rejected.
        for reserved in ["Mainnet", "TESTNET", "DevNet"] {
            assert!(
                matches!(
                    get_quorum_base_url(Network::Devnet, Some(reserved)),
                    Err(TrustedContextProviderError::InvalidDevnetName(_))
                ),
                "expected '{}' to be rejected as a reserved devnet name (case-insensitive)",
                reserved
            );
        }
    }

    /// A trusted SDK's diagnostics read the source from its provider. One
    /// that said nothing would be reported as custom, and one with a mode
    /// would let a caller believe it could switch to SPV.
    #[test]
    fn should_report_its_trusted_source_and_refuse_a_mode_change() {
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Regtest,
            "http://127.0.0.1:1".to_string(),
            NonZeroUsize::new(1).expect("non-zero cache size"),
        )
        .expect("offline provider");

        assert_eq!(provider.quorum_source(), Some(QuorumKeySource::Trusted));
        assert!(matches!(
            provider.set_quorum_mode(ContextProviderMode::Spv),
            Err(ContextProviderError::Config(_))
        ));
        assert!(provider.spv_source_slot().is_none());
    }

    /// Clones, the detached copy a quorum refresh runs on, and the resolver
    /// handed out by `local_resolver` must all see one contract cache: the SDK
    /// registers contracts through one handle and verifies proofs through
    /// another.
    #[cfg(any(feature = "dpns-contract", feature = "all-system-contracts"))]
    #[test]
    fn should_share_one_contract_cache_across_clones_and_the_local_resolver() {
        use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Regtest,
            "http://127.0.0.1:1".to_string(),
            NonZeroUsize::new(1).expect("non-zero cache size"),
        )
        .expect("offline provider");
        let mut contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("DPNS contract");
        contract.set_id(Identifier::new([0x5b; 32]));
        let id = contract.id();

        provider.local_resolver().add_known_contract(contract);

        for handle in [provider.clone(), provider.detached()] {
            assert!(handle.get_known_contract(&id).is_some());
            assert!(handle
                .get_data_contract(&id, PlatformVersion::latest())
                .unwrap()
                .is_some());
        }
        assert!(provider.remove_known_contract(&id));
        assert!(provider.local_resolver().get_known_contract(&id).is_none());
    }

    /// A one-type contract `id` at `version`.
    pub(crate) fn contract_at_version(id: [u8; 32], version: u32) -> DataContract {
        use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
        use dpp::platform_value::platform_value;
        use dpp::platform_value::string_encoding::Encoding;
        use dpp::version::PlatformVersion;

        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::from(id).to_string(Encoding::Base58),
                "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
                "version": version,
                "documentSchemas": {
                    "note": {
                        "type": "object",
                        "properties": {
                            "text": { "type": "string", "maxLength": 10, "position": 0 }
                        },
                        "additionalProperties": false
                    }
                }
            }),
            false,
            PlatformVersion::latest(),
        )
        .expect("the contract parses")
    }

    /// A registered contract replaces a held one of a lower version, and
    /// leaves one of a higher version, which another operation promoted while
    /// the registration waited on its fetch.
    #[test]
    fn should_keep_a_newer_contract_over_a_registered_older_one() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;

        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap();
        let version = |version: u32| Arc::new(contract_at_version([0x71; 32], version));
        let held = |provider: &TrustedHttpContextProvider| {
            provider
                .get_known_contract(&Identifier::from([0x71; 32]))
                .map(|contract| contract.version())
        };
        provider.register_data_contract(version(2));
        provider.register_data_contract(version(3));
        assert_eq!(held(&provider), Some(3), "a newer one replaces");
        provider.register_data_contract(version(2));
        assert_eq!(held(&provider), Some(3), "an older one does not");
    }

    /// A contract added or hydrated replaces a held one of a lower or equal
    /// version, and leaves one of a higher version: an older contract restored
    /// from a saved cache does not undo a promotion.
    #[test]
    fn should_keep_a_newer_contract_over_an_older_one_added_or_hydrated() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;

        let id = Identifier::from([0x73; 32]);
        let held = |provider: &TrustedHttpContextProvider| {
            provider
                .get_known_contract(&id)
                .map(|contract| contract.version())
        };
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap()
        .with_known_contracts(vec![
            contract_at_version([0x73; 32], 3),
            contract_at_version([0x73; 32], 2),
        ]);
        assert_eq!(held(&provider), Some(3), "hydration keeps the newer one");
        provider.add_known_contract(contract_at_version([0x73; 32], 2));
        assert_eq!(
            held(&provider),
            Some(3),
            "an older one added does not replace"
        );
        provider.add_known_contracts(vec![contract_at_version([0x73; 32], 1)]);
        assert_eq!(held(&provider), Some(3), "nor one hydrated");
        provider.add_known_contract(contract_at_version([0x73; 32], 4));
        assert_eq!(held(&provider), Some(4), "a newer one replaces");
        provider.replace_known_contract(contract_at_version([0x73; 32], 1));
        assert_eq!(held(&provider), Some(1), "an explicit replacement replaces");
    }

    #[test]
    fn test_known_contracts() {
        use dpp::version::PlatformVersion;

        // Create a provider
        let provider = TrustedHttpContextProvider::new(
            Network::Testnet,
            None,
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap();

        // Test that initially there are no known contracts
        let contract_id = Identifier::from([1u8; 32]);
        let retrieved = provider
            .get_data_contract(&contract_id, PlatformVersion::latest())
            .unwrap();
        assert!(retrieved.is_none());

        // Test that we can use the builder pattern to add known contracts
        // The builder pattern is more appropriate since contracts are only added during initialization
    }

    /// The app-connect system contract is served only from its activation version on,
    /// matching Drive's `SystemDataContracts::find_by_id`: below it the contract does not
    /// exist in state, and its schema would not even parse under the older meta-schema.
    #[cfg(any(feature = "app-connect-contract", feature = "all-system-contracts"))]
    #[test]
    fn should_serve_app_connect_only_from_protocol_14() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::system_data_contracts::SystemDataContract;
        use dpp::version::PlatformVersion;

        // A numeric loopback URL avoids DNS; contract lookups make no HTTP requests.
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap();
        let id = SystemDataContract::AppConnect.id();

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(13).unwrap())
            .expect("a pre-activation lookup must not error")
            .is_none());

        let contract = provider
            .get_data_contract(&id, PlatformVersion::latest())
            .expect("the lookup must succeed at protocol version 14")
            .expect("the app-connect contract must be served at protocol version 14");
        assert_eq!(contract.id(), id);
    }

    /// The moderation charters system contract is served only from its activation version
    /// on, like the app-connect contract.
    #[cfg(any(
        feature = "moderation-charters-contract",
        feature = "all-system-contracts"
    ))]
    #[test]
    fn should_serve_moderation_charters_only_from_protocol_14() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::system_data_contracts::SystemDataContract;
        use dpp::version::PlatformVersion;

        // A numeric loopback URL avoids DNS; contract lookups make no HTTP requests.
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap();
        let id = SystemDataContract::ModerationCharters.id();

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(13).unwrap())
            .expect("a pre-activation lookup must not error")
            .is_none());

        let contract = provider
            .get_data_contract(&id, PlatformVersion::latest())
            .expect("the lookup must succeed at protocol version 14")
            .expect("the moderation charters contract must be served at protocol version 14");
        assert_eq!(contract.id(), id);
    }

    /// The decision proposals system contract is served only from its activation version
    /// on, protocol version 15, like the app-connect and moderation charters contracts from 14.
    #[cfg(any(
        feature = "decision-proposals-contract",
        feature = "all-system-contracts"
    ))]
    #[test]
    fn should_serve_decision_proposals_only_from_protocol_15() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::system_data_contracts::SystemDataContract;
        use dpp::version::PlatformVersion;

        // A numeric loopback URL avoids DNS; contract lookups make no HTTP requests.
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap();
        let id = SystemDataContract::DecisionProposals.id();

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(14).unwrap())
            .expect("a pre-activation lookup must not error")
            .is_none());

        let contract = provider
            .get_data_contract(&id, PlatformVersion::latest())
            .expect("the lookup must succeed at protocol version 15")
            .expect("the decision proposals contract must be served at protocol version 15");
        assert_eq!(contract.id(), id);
    }

    /// The key exchange system contract is served only from its activation version on,
    /// protocol version 16.
    #[cfg(any(feature = "key-exchange-contract", feature = "all-system-contracts"))]
    #[test]
    fn should_serve_key_exchange_only_from_protocol_16() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::system_data_contracts::SystemDataContract;
        use dpp::version::PlatformVersion;

        // A numeric loopback URL avoids DNS; contract lookups make no HTTP requests.
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap();
        let id = SystemDataContract::KeyExchange.id();

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(15).unwrap())
            .expect("a pre-activation lookup must not error")
            .is_none());

        let contract = provider
            .get_data_contract(&id, PlatformVersion::latest())
            .expect("the lookup must succeed at protocol version 16")
            .expect("the key exchange contract must be served at protocol version 16");
        assert_eq!(contract.id(), id);
    }

    /// The token market system contract is served only from its activation version on.
    #[cfg(any(feature = "token-market-contract", feature = "all-system-contracts"))]
    #[test]
    fn should_serve_token_market_only_from_protocol_18() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::version::PlatformVersion;

        // A numeric loopback URL avoids DNS; contract lookups make no HTTP requests.
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap();
        let id = SystemDataContract::TokenMarket.id();

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(15).unwrap())
            .expect("a pre-activation lookup must not error")
            .is_none());

        let contract = provider
            .get_data_contract(&id, token_marketplace_version())
            .expect("the lookup must succeed at protocol version 19")
            .expect("the token market contract must be served at protocol version 19");
        assert_eq!(contract.id(), id);

        // A copy preloaded into the known contracts is not served before activation either.
        provider.add_known_contract((*contract).clone());
        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(15).unwrap())
            .expect("a pre-activation lookup must not error")
            .is_none());
        assert!(provider
            .get_data_contract(&id, token_marketplace_version())
            .expect("the lookup must succeed at protocol version 19")
            .is_some());
    }

    /// A build without the token market feature still refuses a contract preloaded under the
    /// token market's id before protocol version 19, and serves it from 19.
    #[test]
    fn should_refuse_a_preloaded_token_market_id_before_protocol_18_in_any_build() {
        use dpp::data_contract::config::DataContractConfig;
        use dpp::data_contract::v1::DataContractV1;
        use dpp::version::PlatformVersion;
        use std::collections::BTreeMap;

        let platform_version = token_marketplace_version();
        let id = SystemDataContract::TokenMarket.id();
        let contract = DataContract::V1(DataContractV1 {
            id,
            version: 1,
            owner_id: Identifier::from([2u8; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::default_for_version(platform_version)
                .expect("expected a default config"),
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
        });
        // A numeric loopback URL avoids DNS; contract lookups make no HTTP requests.
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap()
        .with_known_contracts(vec![contract]);

        assert!(provider
            .get_data_contract(&id, PlatformVersion::get(15).unwrap())
            .expect("a pre-activation lookup must not error")
            .is_none());
        assert!(provider
            .get_data_contract(&id, platform_version)
            .expect("the lookup must succeed from protocol version 19")
            .is_some());
    }

    /// A fallback provider that serves an empty contract under any id it is
    /// asked for.
    struct ServesEveryContract;

    impl ContextProvider for ServesEveryContract {
        fn get_data_contract(
            &self,
            id: &Identifier,
            platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            use dpp::data_contract::config::DataContractConfig;
            use dpp::data_contract::v1::DataContractV1;
            use std::collections::BTreeMap;

            Ok(Some(Arc::new(DataContract::V1(DataContractV1 {
                id: *id,
                version: 1,
                owner_id: Identifier::from([2u8; 32]),
                document_types: BTreeMap::new(),
                config: DataContractConfig::default_for_version(platform_version)
                    .expect("expected a default config"),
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
            }))))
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
            Err(ContextProviderError::Config(
                "serves no quorums".to_string(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// The key exchange contract does not exist before protocol version 16, so no source
    /// may serve one under its id there, in any build: not the provider's own known
    /// contracts, already holding one, and not a fallback provider asked after them.
    #[test]
    fn should_refuse_a_key_exchange_contract_from_the_cache_or_the_fallback_before_protocol_16() {
        use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
        use dpp::version::PlatformVersion;

        let id = SystemDataContract::KeyExchange.id();
        let pv15 = PlatformVersion::get(15).unwrap();
        let pv16 = &dpp::version::v16::PLATFORM_V16;
        let mut preloaded = ServesEveryContract
            .get_data_contract(&id, pv16)
            .expect("the contract to preload")
            .expect("the contract to preload")
            .as_ref()
            .clone();
        preloaded.set_version(7);

        // A numeric loopback URL avoids DNS; contract lookups make no HTTP requests.
        let with_cache = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap()
        .with_known_contracts(vec![preloaded]);
        assert!(with_cache
            .get_data_contract(&id, pv15)
            .expect("a pre-activation lookup must not error")
            .is_none());
        // From 16 the contract the cache holds is the one served
        assert_eq!(
            with_cache
                .get_data_contract(&id, pv16)
                .expect("the lookup must succeed from protocol version 16")
                .map(|contract| contract.version()),
            Some(7)
        );

        let with_fallback = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap()
        .with_fallback_provider(ServesEveryContract);
        assert!(with_fallback
            .get_data_contract(&id, pv15)
            .expect("a pre-activation lookup must not error")
            .is_none());
        assert!(with_fallback
            .get_data_contract(&id, pv16)
            .expect("the lookup must succeed from protocol version 16")
            .is_some());
    }

    /// The token market contract does not exist before protocol version 19,
    /// so no source may serve one under its id there: a fallback provider
    /// asked after the local contracts must not be able to supply it either.
    #[test]
    fn should_refuse_a_token_market_contract_from_the_fallback_before_protocol_18() {
        use dpp::version::PlatformVersion;

        // A numeric loopback URL avoids DNS; contract lookups make no HTTP requests.
        let provider = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://127.0.0.1".to_string(),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap()
        .with_fallback_provider(ServesEveryContract);
        let pv15 = PlatformVersion::get(15).unwrap();

        let app_contract = Identifier::new([0x5a; 32]);
        assert!(
            provider
                .get_data_contract(&app_contract, pv15)
                .expect("the fallback answers")
                .is_some(),
            "the fallback must be asked for a contract the provider does not hold"
        );

        let token_market = SystemDataContract::TokenMarket.id();
        assert!(provider
            .get_data_contract(&token_market, pv15)
            .expect("a pre-activation lookup must not error")
            .is_none());
        assert!(provider
            .get_data_contract(&token_market, token_marketplace_version())
            .expect("the lookup must succeed from protocol version 19")
            .is_some());
    }

    #[test]
    fn test_domain_resolution_check() {
        // Test with a domain that should resolve (using localhost)
        let result = TrustedHttpContextProvider::verify_domain_resolves("https://localhost");
        assert!(result.is_ok());

        // Test with HTTP URL (should use port 80 by default)
        let result = TrustedHttpContextProvider::verify_domain_resolves("http://localhost");
        assert!(result.is_ok());

        // Test with an invalid domain that won't resolve
        let result = TrustedHttpContextProvider::verify_domain_resolves(
            "https://this-domain-definitely-does-not-exist-12345.com",
        );
        assert!(result.is_err());

        // Test with an invalid URL
        let result = TrustedHttpContextProvider::verify_domain_resolves("not-a-valid-url");
        assert!(result.is_err());

        // Test with unknown scheme - should fail due to port_or_known_default returning None
        let result = TrustedHttpContextProvider::verify_domain_resolves("unknown://localhost");
        assert!(result.is_err());
    }

    #[test]
    fn test_provider_creation_with_invalid_domain() {
        // This test will fail if we try to create a provider with an invalid devnet name
        // that results in a non-resolving domain
        let result = TrustedHttpContextProvider::new(
            Network::Devnet,
            Some("nonexistent-devnet-12345".to_string()),
            NonZeroUsize::new(100).unwrap(),
        );

        assert!(result.is_err());
    }

    #[test]
    fn test_provider_with_custom_url() {
        // Test with a valid custom URL (localhost should resolve)
        let result = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://localhost:8080".to_string(),
            NonZeroUsize::new(100).unwrap(),
        );
        assert!(result.is_ok());

        let provider = result.unwrap();
        assert_eq!(provider.base_url, "https://localhost:8080");

        // Test with an invalid custom URL
        let result = TrustedHttpContextProvider::new_with_url(
            Network::Testnet,
            "https://this-domain-definitely-does-not-exist-12345.com".to_string(),
            NonZeroUsize::new(100).unwrap(),
        );
        assert!(result.is_err());
    }
}
