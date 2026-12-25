//! Example ContextProvider that uses the Core RPC API and the Sdk to fetch data.

use crate::core::LowLevelDashCoreClient;
use crate::platform::Fetch;
use crate::sync::block_on;
use crate::{Error, Sdk};
use arc_swap::ArcSwapAny;
use dash_context_provider::{ContextProvider, ContextProviderError};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::TokenConfiguration;
use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
use dpp::version::PlatformVersion;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::Arc;

/// Context provider that uses the Core RPC API and the Sdk to fetch data.
///
/// Example [ContextProvider] used by the Sdk for testing purposes.
pub struct GrpcContextProvider {
    /// Core client
    core: LowLevelDashCoreClient,
    /// [Sdk] to use when fetching data from Platform
    ///
    /// Note that if the `sdk` is `None`, the context provider will not be able to fetch data itself and will rely on
    /// values set by the user in the caches: `data_contracts_cache`, `quorum_public_keys_cache`.
    ///
    /// We use [Arc] as we have circular dependencies between Sdk and ContextProvider.
    sdk: ArcSwapAny<Arc<Option<Sdk>>>,

    /// Data contracts cache.
    ///
    /// Users can insert new data contracts into the cache using [`Cache::put`].
    pub data_contracts_cache: Cache<Identifier, DataContract>,

    /// Token configurations cache.
    ///
    /// Users can insert new token configurations into the cache using [`Cache::put`].
    pub token_configurations_cache: Cache<Identifier, TokenConfiguration>,

    /// Quorum public keys cache.
    ///
    /// Key is a tuple of quorum hash and quorum type. Value is a quorum public key.
    ///
    /// Users can insert new quorum public keys into the cache using [`Cache::put`].
    pub quorum_public_keys_cache: Cache<([u8; 32], u32), [u8; 48]>,

    /// Directory where to store dumped data.
    ///
    /// This is used to store data that is fetched from Platform and can be used for testing purposes.
    #[cfg(feature = "mocks")]
    pub dump_dir: Option<std::path::PathBuf>,
}

impl GrpcContextProvider {
    /// Create new context provider.
    ///
    /// Note that if the `sdk` is `None`, the context provider will not be able to fetch data itself and will rely on
    /// values set by the user in the caches: `data_contracts_cache`, `quorum_public_keys_cache`.
    ///
    /// Sdk can be set later with [`GrpcContextProvider::set_sdk`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sdk: Option<Sdk>,
        core_ip: &str,
        core_port: u16,
        core_user: &str,
        core_password: &str,

        data_contracts_cache_size: NonZeroUsize,
        token_config_cache_size: NonZeroUsize,
        quorum_public_keys_cache_size: NonZeroUsize,
    ) -> Result<Self, Error> {
        let core_client =
            LowLevelDashCoreClient::new(core_ip, core_port, core_user, core_password)?;
        Ok(Self {
            core: core_client,
            sdk: ArcSwapAny::new(Arc::new(sdk)),
            data_contracts_cache: Cache::new(data_contracts_cache_size),
            token_configurations_cache: Cache::new(token_config_cache_size),
            quorum_public_keys_cache: Cache::new(quorum_public_keys_cache_size),
            #[cfg(feature = "mocks")]
            dump_dir: None,
        })
    }

    /// Set the Sdk to use when fetching data from Platform.
    /// This is useful when the Sdk is created after the ContextProvider.
    ///
    /// Note that if the `sdk` is `None`, the context provider will not be able to fetch data itself and will rely on
    /// values set by the user in the caches: `data_contracts_cache`, `quorum_public_keys_cache`.
    pub fn set_sdk(&self, sdk: Option<Sdk>) {
        self.sdk.store(Arc::new(sdk));
    }
    /// Set the directory where to store dumped data.
    ///
    /// When set, the context provider will store data fetched from Platform into this directory.
    #[cfg(feature = "mocks")]
    pub fn set_dump_dir(&mut self, dump_dir: Option<std::path::PathBuf>) {
        self.dump_dir = dump_dir;
    }

    /// Save quorum public key to disk.
    ///
    /// Files are named: `quorum_pubkey-<int_quorum_type>-<hex_quorum_hash>.json`
    ///
    /// Note that this will overwrite files with the same quorum type and quorum hash.
    ///
    /// Any errors are logged on `warn` level and ignored.
    #[cfg(feature = "mocks")]
    fn dump_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
        public_key: &[u8],
    ) {
        use hex::ToHex;

        let path = match &self.dump_dir {
            Some(p) => p,
            None => return,
        };

        let encoded = hex::encode(public_key);

        let file = path.join(format!(
            "quorum_pubkey-{}-{}.json",
            quorum_type,
            quorum_hash.encode_hex::<String>()
        ));

        if let Err(e) = std::fs::write(file, encoded) {
            tracing::warn!("Unable to write dump file {:?}: {}", path, e);
        }
    }

    /// Save data contract to disk.
    ///
    /// Files are named: `data_contract-<hex_data_contract_id>.json`
    ///
    /// Note that this will overwrite files with the same data contract ID.
    ///
    /// Any errors are logged on `warn` level and ignored.
    #[cfg(feature = "mocks")]
    fn dump_data_contract(&self, data_contract: &DataContract) {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use hex::ToHex;

        let path = match &self.dump_dir {
            Some(p) => p,
            None => return,
        };
        let id = data_contract.id();

        let file = path.join(format!("data_contract-{}.json", id.encode_hex::<String>()));

        let encoded = serde_json::to_vec(data_contract).expect("serialize data contract");
        if let Err(e) = std::fs::write(file, encoded) {
            tracing::warn!("Unable to write dump file {:?}: {}", path, e);
        }
    }
}

impl ContextProvider for GrpcContextProvider {
    fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32], // quorum hash is 32 bytes
        core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        if let Some(key) = self
            .quorum_public_keys_cache
            .get(&(quorum_hash, quorum_type))
        {
            return Ok(*key);
        };

        let key = self.core.get_quorum_public_key(quorum_type, quorum_hash)?;

        self.quorum_public_keys_cache
            .put((quorum_hash, quorum_type), key);

        #[cfg(feature = "mocks")]
        self.dump_quorum_public_key(quorum_type, quorum_hash, core_chain_locked_height, &key);

        Ok(key)
    }

    fn get_data_contract(
        &self,
        data_contract_id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        if let Some(contract) = self.data_contracts_cache.get(data_contract_id) {
            return Ok(Some(contract));
        };
        let sdk_guard = self.sdk.load();

        let sdk = match sdk_guard.as_ref() {
            Some(sdk) => sdk,
            None => {
                tracing::warn!("data contract cache miss and no sdk provided, skipping fetch");
                return Ok(None);
            }
        };

        let contract_id = *data_contract_id;

        let sdk_cloned = sdk.clone();

        let data_contract: Option<DataContract> =
            block_on(async move { DataContract::fetch(&sdk_cloned, contract_id).await })?
                .map_err(|e| ContextProviderError::DataContractFailure(e.to_string()))?;

        #[cfg(feature = "mocks")]
        if let Some(ref dc) = data_contract {
            self.dump_data_contract(dc);
        }

        // A newer contract registered while this one was fetched stays, and is the answer. So
        // is one registered while a fetch that found none ran.
        Ok(match data_contract {
            Some(dc) => {
                let fetched_version = dc.version();
                Some(
                    self.data_contracts_cache
                        .put_unless(*data_contract_id, dc, |held| {
                            held.version() > fetched_version
                        }),
                )
            }
            None => self.data_contracts_cache.get(data_contract_id),
        })
    }

    /// Keeps a held contract of a higher version, deciding under the cache's lock: a
    /// registration that waited on a fetch does not replace a newer contract registered
    /// meanwhile.
    fn register_data_contract(&self, contract: Arc<DataContract>) {
        let version = contract.version();
        self.data_contracts_cache
            .put_unless(contract.id(), (*contract).clone(), |held| {
                held.version() > version
            });
    }

    /// The token configuration cached under `token_id`, else the one in the held contract
    /// that defines the token: the SDK registers the contract of a token whose proof it reads
    /// with the token's configuration.
    fn get_token_configuration(
        &self,
        token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        if let Some(config) = self.token_configurations_cache.get(token_id) {
            return Ok(Some((*config).clone()));
        }
        let held = self.data_contracts_cache.find_map(|contract| {
            contract
                .tokens()
                .iter()
                .find_map(|(position, configuration)| {
                    (contract.token_id(*position).as_ref() == Some(token_id))
                        .then(|| configuration.clone())
                })
        });
        if held.is_none() {
            tracing::warn!("token config cache miss");
        }
        Ok(held)
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        self.core.get_platform_activation_height()
    }
}

/// Thread-safe cache of various objects inside the SDK.
///
/// This is used to cache objects that are expensive to fetch from Platform, like data contracts.
pub struct Cache<K: Hash + Eq, V> {
    // We use a RwLock to allow access to the cache when we don't have mutable &self
    // And we use Arc to allow multiple threads to access the cache without having to clone it
    inner: std::sync::RwLock<lru::LruCache<K, Arc<V>>>,
}

impl<K: Hash + Eq, V> Cache<K, V> {
    /// Create new cache
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            // inner: std::sync::Mutex::new(lru::LruCache::new(capacity)),
            inner: std::sync::RwLock::new(lru::LruCache::new(capacity)),
        }
    }

    /// Get a reference to the value stored under `k`.
    pub fn get(&self, k: &K) -> Option<Arc<V>> {
        let mut guard = self.inner.write().expect("cache lock poisoned");
        guard.get(k).map(Arc::clone)
    }

    /// The first value `f` maps to `Some`, in no particular order. Reading does not change
    /// which values are the least recently used.
    pub fn find_map<R>(&self, f: impl FnMut(&V) -> Option<R>) -> Option<R> {
        let guard = self.inner.read().expect("cache lock poisoned");
        guard.iter().map(|(_, value)| value.as_ref()).find_map(f)
    }

    /// Insert a new value into the cache.
    pub fn put(&self, k: K, v: V) {
        let mut guard = self.inner.write().expect("cache lock poisoned");
        guard.put(k, Arc::new(v));
    }

    /// Insert `v` under `k` unless `keep_held` says the value held there stays, deciding
    /// under the cache's lock, and return the value the cache holds after.
    pub fn put_unless(&self, k: K, v: V, keep_held: impl FnOnce(&V) -> bool) -> Arc<V> {
        let mut guard = self.inner.write().expect("cache lock poisoned");
        if let Some(held) = guard.get(&k).filter(|held| keep_held(held)) {
            return Arc::clone(held);
        }
        let value = Arc::new(v);
        guard.put(k, Arc::clone(&value));
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::platform_value::platform_value;
    use dpp::platform_value::string_encoding::Encoding;

    /// A one-type contract `id` at `version`.
    fn contract_at_version(id: [u8; 32], version: u32) -> DataContract {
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

    /// A registration that waited on its fetch while a newer contract was registered, as a
    /// reader does between its last lookup and its registration, leaves the newer one: an
    /// older registration never replaces it, a newer one does.
    #[test]
    fn should_keep_a_newer_contract_registered_while_an_older_one_was_fetched() {
        let size = NonZeroUsize::new(8).expect("non-zero");
        let provider =
            GrpcContextProvider::new(None, "127.0.0.1", 1, "user", "password", size, size, size)
                .expect("a provider");
        let id = Identifier::from([0x73; 32]);
        let held = |provider: &GrpcContextProvider| {
            provider
                .get_data_contract(&id, PlatformVersion::latest())
                .expect("the provider answers")
                .map(|contract| contract.version())
        };

        provider.register_data_contract(Arc::new(contract_at_version([0x73; 32], 3)));
        provider.register_data_contract(Arc::new(contract_at_version([0x73; 32], 2)));
        assert_eq!(
            held(&provider),
            Some(3),
            "the older registration keeps the newer"
        );
        provider.register_data_contract(Arc::new(contract_at_version([0x73; 32], 4)));
        assert_eq!(held(&provider), Some(4), "a newer registration replaces");
    }

    /// The SDK registers the contract of a token whose last claim it reads, so a held
    /// contract answers for its tokens' configurations.
    #[test]
    fn should_serve_the_token_configuration_of_a_registered_contract() {
        use dpp::data_contract::accessors::v1::DataContractV1Setters;
        use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;

        let size = NonZeroUsize::new(8).expect("non-zero");
        let provider =
            GrpcContextProvider::new(None, "127.0.0.1", 1, "user", "password", size, size, size)
                .expect("a provider");
        let mut contract = contract_at_version([0x74; 32], 1);
        let configuration =
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
        contract.add_token(2, configuration.clone());
        let token_id = contract.token_id(2).expect("the token's id");
        assert!(provider
            .get_token_configuration(&token_id)
            .expect("a lookup")
            .is_none());

        provider.register_data_contract(Arc::new(contract));
        assert_eq!(
            provider
                .get_token_configuration(&token_id)
                .expect("a lookup"),
            Some(configuration)
        );
    }
}
