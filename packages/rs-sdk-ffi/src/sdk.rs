//! SDK initialization and configuration

use std::sync::{Arc, OnceLock};
use tokio::runtime::Runtime;
use tracing::{error, info, warn};

use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::{DataContract, Identifier};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::sdk::AddressList;
use dash_sdk::{Sdk, SdkBuilder};
use std::ffi::CStr;
use std::str::FromStr;

use dash_context_provider::ContextProvider;
use dash_context_provider::{
    AdaptiveContextProvider, ContextProviderMode, ContractSource, QuorumKeySource,
    SpvContextProvider,
};
use rs_sdk_trusted_context_provider::{LocalContextResolver, TrustedHttpContextProvider};

use crate::context_provider::{ContextProviderHandle, ContextProviderWrapper, CoreSDKHandle};
use crate::runtime::BigStackRuntime;
use crate::types::{DashSDKConfig, FFINetwork, Network, SDKHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Extended SDK configuration with context provider support
#[repr(C)]
pub struct DashSDKConfigExtended {
    /// Base SDK configuration
    pub base_config: DashSDKConfig,
    /// Optional context provider handle
    pub context_provider: *mut ContextProviderHandle,
    /// Optional Core SDK handle for automatic context provider creation
    pub core_sdk_handle: *mut CoreSDKHandle,
}

fn apply_version(builder: SdkBuilder, platform_version: u32) -> Result<SdkBuilder, DashSDKError> {
    if platform_version == 0 {
        return Ok(builder);
    }
    match dash_sdk::dpp::version::PlatformVersion::get(platform_version) {
        Ok(v) => Ok(builder.with_version(v)),
        Err(e) => Err(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            format!("Invalid platform_version {}: {}", platform_version, e),
        )),
    }
}

/// Internal SDK wrapper
///
/// A single `SDKHandle` is used from several threads at once (the Swift SDK
/// runs Platform queries concurrently off the caller's actor), so every FFI
/// entry point that is handed a live handle must borrow it shared:
/// `&*(handle as *const SDKWrapper)`. Nothing here needs `&mut` once the
/// wrapper is built: `Sdk` is `Send + Sync`, `runtime` is an `Arc`, and the
/// trusted provider mutates only through its own interior locks. Taking
/// `&mut SDKWrapper` from a handle another thread may be using would alias a
/// live shared borrow, which is undefined behaviour even if nothing is
/// written. The one exclusive operation is `dash_sdk_destroy`, whose contract
/// is that the caller has already stopped every other use of the handle.
///
/// Native code can replace the SDK's context provider through
/// `dash_sdk_get_inner_sdk_ptr`, so every FFI that asks about the provider,
/// changes it or reads contracts through it goes to `sdk.context_provider()`.
/// The wrapper keeps only what `dash_sdk_get_status` reports about the
/// provider the SDK was built with.
pub(crate) struct SDKWrapper {
    pub sdk: Sdk,
    pub runtime: Arc<BigStackRuntime>,
    /// The trusted provider this SDK was built with, for its cache size in
    /// `dash_sdk_get_status`.
    pub trusted_provider: Option<Arc<TrustedHttpContextProvider>>,
    /// The kind of provider this SDK was built with, for
    /// `dash_sdk_get_status`. `None` for a provider this crate did not build.
    pub(crate) provider_kind: Option<FixedContextProviderKind>,
}

impl SDKWrapper {
    fn new(sdk: Sdk, runtime: Runtime) -> Self {
        SDKWrapper {
            sdk,
            runtime: Arc::new(BigStackRuntime::new(runtime)),
            trusted_provider: None,
            provider_kind: None,
        }
    }

    #[allow(dead_code)]
    fn new_with_trusted_provider(
        sdk: Sdk,
        runtime: Runtime,
        provider: Arc<TrustedHttpContextProvider>,
    ) -> Self {
        SDKWrapper {
            sdk,
            runtime: Arc::new(BigStackRuntime::new(runtime)),
            trusted_provider: Some(provider),
            provider_kind: Some(FixedContextProviderKind::Trusted),
        }
    }

    /// The data contract with `id`, from the SDK's current context provider:
    /// the one that verifies its proofs.
    pub(crate) fn data_contract(&self, id: &Identifier) -> Result<Arc<DataContract>, FFIError> {
        let provider = self
            .sdk
            .context_provider()
            .ok_or_else(|| FFIError::InternalError("SDK has no context provider".to_string()))?;
        provider
            .get_data_contract(id, self.sdk.version())
            .map_err(|e| {
                FFIError::InternalError(format!("Failed to get contract from context: {}", e))
            })?
            .ok_or_else(|| {
                FFIError::InternalError(format!(
                    "Contract {} not found in the SDK's context provider",
                    id.to_string(Encoding::Base58)
                ))
            })
    }

    #[cfg(test)]
    pub fn new_mock() -> Self {
        let runtime = init_or_get_runtime().expect("Failed to create runtime");
        // Create a mock SDK using the mock builder
        let sdk = SdkBuilder::new_mock()
            .build()
            .expect("Failed to create test SDK");
        SDKWrapper {
            sdk,
            runtime,
            trusted_provider: None,
            provider_kind: None,
        }
    }
}

// Shared Tokio runtime to avoid exhausting file descriptors when creating many SDK instances
static RUNTIME: OnceLock<Arc<BigStackRuntime>> = OnceLock::new();

fn init_or_get_runtime() -> Result<Arc<BigStackRuntime>, String> {
    if let Some(rt) = RUNTIME.get() {
        return Ok(rt.clone());
    }
    let rt =
        BigStackRuntime::build_shared().map_err(|e| format!("Failed to create runtime: {}", e))?;
    let arc = Arc::new(rt);
    let _ = RUNTIME.set(arc.clone());
    Ok(arc)
}

/// Create a new SDK instance
///
/// # Safety
/// - `config` must be a valid pointer to a DashSDKConfig structure for the duration of the call.
/// - The returned handle inside `DashSDKResult` must be destroyed using the SDK destroy function to avoid leaks.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_create(config: *const DashSDKConfig) -> DashSDKResult {
    if config.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Config is null".to_string(),
        ));
    }

    let config = &*config;

    // Parse configuration
    let network: Network = config.network.into();

    // Use shared runtime
    let runtime = match init_or_get_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(DashSDKErrorCode::InternalError, e));
        }
    };

    // Parse DAPI addresses
    let builder = if config.dapi_addresses.is_null() {
        // Use mock SDK if no addresses provided
        SdkBuilder::new_mock().with_network(network)
    } else {
        let addresses_str = match unsafe { CStr::from_ptr(config.dapi_addresses) }.to_str() {
            Ok(s) => s,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Invalid DAPI addresses string: {}", e),
                ))
            }
        };

        if addresses_str.is_empty() {
            // Use mock SDK if addresses string is empty
            SdkBuilder::new_mock().with_network(network)
        } else {
            // Parse the address list
            let address_list = match AddressList::from_str(addresses_str) {
                Ok(list) => list,
                Err(e) => {
                    return DashSDKResult::error(DashSDKError::new(
                        DashSDKErrorCode::InvalidParameter,
                        format!("Failed to parse DAPI addresses: {}", e),
                    ))
                }
            };

            SdkBuilder::new(address_list).with_network(network)
        }
    };

    let builder = match apply_version(builder, config.platform_version) {
        Ok(b) => b,
        Err(e) => return DashSDKResult::error(e),
    };

    // Build SDK
    let sdk_result = builder.build().map_err(FFIError::from);

    match sdk_result {
        Ok(sdk) => {
            // Clone Arc<Runtime> into the wrapper
            let wrapper = Box::new(SDKWrapper {
                sdk,
                runtime,
                trusted_provider: None,
                provider_kind: None,
            });
            let handle = Box::into_raw(wrapper) as *mut SDKHandle;
            DashSDKResult::success(handle as *mut std::os::raw::c_void)
        }
        Err(e) => DashSDKResult::error(e.into()),
    }
}

/// Create a new SDK instance with extended configuration including context provider
///
/// # Safety
/// - `config` must be a valid pointer to a DashSDKConfigExtended structure for the duration of the call.
/// - Any embedded pointers (context_provider/core_sdk_handle) must be valid when non-null.
/// - The returned handle inside `DashSDKResult` must be destroyed using the SDK destroy function to avoid leaks.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_create_extended(
    config: *const DashSDKConfigExtended,
) -> DashSDKResult {
    if config.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Config is null".to_string(),
        ));
    }

    let config = &*config;
    let base_config = &config.base_config;

    // Parse configuration
    let network: Network = base_config.network.into();

    // Use shared runtime
    let runtime = match init_or_get_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(DashSDKErrorCode::InternalError, e));
        }
    };

    // Parse DAPI addresses
    let mut builder = if base_config.dapi_addresses.is_null() {
        // Use mock SDK if no addresses provided
        SdkBuilder::new_mock().with_network(network)
    } else {
        let addresses_str = match unsafe { CStr::from_ptr(base_config.dapi_addresses) }.to_str() {
            Ok(s) => s,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Invalid DAPI addresses string: {}", e),
                ))
            }
        };

        if addresses_str.is_empty() {
            // Use mock SDK if addresses string is empty
            SdkBuilder::new_mock().with_network(network)
        } else {
            // Parse the address list
            let address_list = match AddressList::from_str(addresses_str) {
                Ok(list) => list,
                Err(e) => {
                    return DashSDKResult::error(DashSDKError::new(
                        DashSDKErrorCode::InvalidParameter,
                        format!("Failed to parse DAPI addresses: {}", e),
                    ))
                }
            };

            SdkBuilder::new(address_list).with_network(network)
        }
    };

    // Check if context provider is provided
    if !config.context_provider.is_null() {
        let provider_wrapper = &*(config.context_provider as *const ContextProviderWrapper);
        builder = builder.with_context_provider(provider_wrapper.provider());
    } else if !config.core_sdk_handle.is_null() {
        // Use registered global callbacks if available; otherwise return an error
        if let Some(callback_provider) =
            crate::context_callbacks::CallbackContextProvider::from_global()
        {
            builder = builder.with_context_provider(callback_provider);
        } else {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                "Failed to create context provider. Make sure to call dash_sdk_register_context_callbacks first.".to_string(),
            ));
        }
    } else {
        // No context provider specified - try to use global callbacks if available
        if let Some(callback_provider) =
            crate::context_callbacks::CallbackContextProvider::from_global()
        {
            builder = builder.with_context_provider(callback_provider);
        }
    }

    let builder = match apply_version(builder, base_config.platform_version) {
        Ok(b) => b,
        Err(e) => return DashSDKResult::error(e),
    };

    // Build SDK
    let sdk_result = builder.build().map_err(FFIError::from);

    match sdk_result {
        Ok(sdk) => {
            let wrapper = Box::new(SDKWrapper {
                sdk,
                runtime,
                trusted_provider: None,
                provider_kind: None,
            });
            let handle = Box::into_raw(wrapper) as *mut SDKHandle;
            DashSDKResult::success(handle as *mut std::os::raw::c_void)
        }
        Err(e) => DashSDKResult::error(e.into()),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FixedContextProviderKind {
    Trusted,
    Spv,
    Adaptive,
}

struct FixedProviderParts {
    provider: Arc<dyn ContextProvider>,
    trusted: Option<Arc<TrustedHttpContextProvider>>,
}

/// Create an SDK with a fixed trusted context provider.
///
/// # Safety
/// `config` must be valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_create_trusted(config: *const DashSDKConfig) -> DashSDKResult {
    dash_sdk_create_with_fixed_provider(config, FixedContextProviderKind::Trusted)
}

/// Create an SDK with a fixed production SPV context provider.
///
/// Quorum lookups fail closed until a wallet manager publishes its SPV client
/// and the client has synced. Contracts and tokens come from a local cache and
/// the embedded system contracts. The trusted quorum service is never built,
/// so `quorum_url` is ignored.
///
/// # Safety
/// `config` must be valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_create_spv(config: *const DashSDKConfig) -> DashSDKResult {
    dash_sdk_create_with_fixed_provider(config, FixedContextProviderKind::Spv)
}

/// Create an SDK with a fixed adaptive context provider, in Auto mode.
///
/// Auto asks a wallet manager's SPV client for quorum keys once one serves
/// this SDK and has synced, and the trusted quorum service before that and
/// for any Platform quorum key SPV cannot serve. See
/// `dash_sdk_set_context_provider_mode`.
///
/// # Safety
/// `config` must be valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_create_adaptive(config: *const DashSDKConfig) -> DashSDKResult {
    dash_sdk_create_with_fixed_provider(config, FixedContextProviderKind::Adaptive)
}

unsafe fn dash_sdk_create_with_fixed_provider(
    config: *const DashSDKConfig,
    provider_kind: FixedContextProviderKind,
) -> DashSDKResult {
    if config.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Config is null".to_string(),
        ));
    }

    let config = &*config;

    // Parse configuration
    let network: Network = config.network.into();

    // Use shared runtime
    let runtime = match init_or_get_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(DashSDKErrorCode::InternalError, e));
        }
    };

    info!(?network, ?provider_kind, "creating SDK context provider");

    // Parse DAPI addresses. Every fixed-provider SDK needs real addresses.
    // Devnet/regtest have no built-in defaults; callers must supply
    // `dapi_addresses` (and typically `quorum_url`) for those networks.
    let builder = if config.dapi_addresses.is_null() {
        info!("no DAPI addresses provided, using defaults for network");
        match network {
            Network::Testnet => SdkBuilder::new_testnet(),
            Network::Mainnet => SdkBuilder::new_mainnet(),
            _ => {
                error!(?network, "no DAPI addresses for network");
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("DAPI addresses not available for network: {:?}", network),
                ));
            }
        }
    } else {
        let addresses_str = match unsafe { CStr::from_ptr(config.dapi_addresses) }.to_str() {
            Ok(s) => s,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Invalid DAPI addresses string: {}", e),
                ))
            }
        };

        if addresses_str.is_empty() {
            error!("empty DAPI addresses provided");
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "DAPI addresses cannot be empty".to_string(),
            ));
        } else {
            info!(addresses = addresses_str, "using provided DAPI addresses");
            // Parse the address list
            let address_list = match AddressList::from_str(addresses_str) {
                Ok(list) => {
                    info!("successfully parsed DAPI addresses");
                    list
                }
                Err(e) => {
                    error!(error = %e, "failed to parse DAPI addresses");
                    return DashSDKResult::error(DashSDKError::new(
                        DashSDKErrorCode::InvalidParameter,
                        format!("Failed to parse DAPI addresses: {}", e),
                    ));
                }
            };

            SdkBuilder::new(address_list).with_network(network)
        }
    };

    let provider_parts = match fixed_provider_parts(config, network, provider_kind) {
        Ok(parts) => parts,
        Err(error) => return DashSDKResult::error(error),
    };

    info!(
        ?provider_kind,
        "adding fixed context provider to SDK builder"
    );
    let builder = builder.with_context_provider_arc(provider_parts.provider);

    let builder = match apply_version(builder, config.platform_version) {
        Ok(b) => b,
        Err(e) => return DashSDKResult::error(e),
    };

    // Build SDK
    let sdk_result = builder.build().map_err(FFIError::from);

    match sdk_result {
        Ok(sdk) => {
            // Trusted and Adaptive may route quorum lookups to the trusted
            // service, so warm its cache; strict SPV has no trusted provider.
            if let Some(trusted) = &provider_parts.trusted {
                let provider_for_prefetch = Arc::clone(trusted);
                let runtime_clone = runtime.handle().clone();
                runtime_clone.spawn(async move {
                    // Quorum key fetches that come in while this runs share it.
                    match provider_for_prefetch.refresh_quorum_caches().await {
                        Ok(_) => info!("successfully prefetched trusted quorums"),
                        Err(e) => {
                            warn!(error = %e, "failed to prefetch trusted quorums; continuing")
                        }
                    }
                });
            }

            let wrapper = Box::new(SDKWrapper {
                sdk,
                runtime,
                trusted_provider: provider_parts.trusted,
                provider_kind: Some(provider_kind),
            });
            let handle = Box::into_raw(wrapper) as *mut SDKHandle;
            DashSDKResult::success(handle as *mut std::os::raw::c_void)
        }
        Err(e) => DashSDKResult::error(e.into()),
    }
}

/// Build the context provider of `kind`, and the trusted provider it uses if
/// any.
///
/// Trusted and Adaptive read contracts from the trusted provider's own local
/// cache, so contracts the SDK registers and contracts the provider verifies
/// proofs with are one set. Strict SPV gets a standalone cache and never
/// builds the trusted provider.
unsafe fn fixed_provider_parts(
    config: &DashSDKConfig,
    network: Network,
    kind: FixedContextProviderKind,
) -> Result<FixedProviderParts, DashSDKError> {
    if kind == FixedContextProviderKind::Spv {
        let provider = Arc::new(SpvContextProvider::new(
            Arc::new(LocalContextResolver::new()) as Arc<dyn ContractSource>,
            network,
        ));
        return Ok(FixedProviderParts {
            provider,
            trusted: None,
        });
    }

    // See `build_trusted_provider` for how the quorum lookup base URL is chosen.
    let trusted = Arc::new(build_trusted_provider(
        network,
        explicit_quorum_url(config)?,
    )?);
    if kind == FixedContextProviderKind::Trusted {
        return Ok(FixedProviderParts {
            provider: Arc::clone(&trusted) as Arc<dyn ContextProvider>,
            trusted: Some(trusted),
        });
    }
    let adaptive = Arc::new(
        AdaptiveContextProvider::new(
            Arc::clone(&trusted) as Arc<dyn ContextProvider>,
            trusted.local_resolver() as Arc<dyn ContractSource>,
            network,
        )
        .map_err(|e| {
            DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Failed to create adaptive context provider: {}", e),
            )
        })?,
    );
    Ok(FixedProviderParts {
        provider: adaptive as Arc<dyn ContextProvider>,
        trusted: Some(trusted),
    })
}

/// The caller's quorum lookup base URL; an empty string means none.
unsafe fn explicit_quorum_url(config: &DashSDKConfig) -> Result<Option<String>, DashSDKError> {
    if config.quorum_url.is_null() {
        return Ok(None);
    }
    match CStr::from_ptr(config.quorum_url).to_str() {
        Ok(s) if !s.is_empty() => Ok(Some(s.to_string())),
        Ok(_) => Ok(None),
        Err(e) => Err(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            format!("Invalid quorum URL string: {}", e),
        )),
    }
}

/// Quorum and contract cache size of the trusted context provider.
const TRUSTED_PROVIDER_CACHE_SIZE: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(100) {
    Some(size) => size,
    None => panic!("the cache size is not zero"),
};

/// Build the trusted context provider of [`dash_sdk_create_trusted`].
///
/// The quorum lookup base URL is, in order: the caller's `quorum_url`
/// (required for devnet, also usable for non-default mainnet/testnet shards),
/// the local quorum sidecar `127.0.0.1:22444` on regtest (the dashmate Docker
/// default), or the network's default.
///
/// Its synchronous lookup never fetches. A quorum key newer than the cache is
/// fetched asynchronously by the SDK, which then verifies the response it
/// already holds again: proof verification never blocks on the network, and
/// concurrent misses share one refresh.
pub(crate) fn build_trusted_provider(
    network: Network,
    quorum_url: Option<String>,
) -> Result<TrustedHttpContextProvider, DashSDKError> {
    let cache_size = TRUSTED_PROVIDER_CACHE_SIZE;
    let provider = if let Some(quorum_url) = quorum_url {
        info!(
            quorum_url = %quorum_url,
            "dash_sdk_create_trusted: using caller-provided quorum URL"
        );
        rs_sdk_trusted_context_provider::TrustedHttpContextProvider::new_with_url(
            network, quorum_url, cache_size,
        )
        .map_err(|e| {
            error!(error = %e, "dash_sdk_create_trusted: failed to create context provider from override URL");
            DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Failed to create context provider: {}", e),
            )
        })?
    } else if matches!(network, Network::Regtest) {
        info!("dash_sdk_create_trusted: using local quorum sidecar for regtest");
        let provider = rs_sdk_trusted_context_provider::TrustedHttpContextProvider::new_with_url(
            network,
            "http://127.0.0.1:22444".to_string(),
            cache_size,
        )
        .map_err(|e| {
            error!(error = %e, "dash_sdk_create_trusted: failed to create local context provider");
            DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Failed to create local context provider: {}", e),
            )
        })?;
        info!("dash_sdk_create_trusted: local trusted context provider created");
        provider
    } else {
        let provider = rs_sdk_trusted_context_provider::TrustedHttpContextProvider::new(
            network, None, // Use default quorum lookup endpoints
            cache_size,
        )
        .map_err(|e| {
            error!(error = %e, "dash_sdk_create_trusted: failed to create trusted context provider");
            DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Failed to create trusted context provider: {}", e),
            )
        })?;
        info!("dash_sdk_create_trusted: trusted context provider created");
        provider
    };
    Ok(provider.with_refetch_if_not_found(false))
}

/// Destroy an SDK instance
/// # Safety
/// - `handle` must be a valid pointer previously returned by this SDK and not yet destroyed.
/// - It may be null (no-op). After this call the handle must not be used again.
/// - This is the only entry point that takes the wrapper exclusively, so no
///   other call on the same handle may be in flight or start concurrently.
///   The Swift SDK calls it only from `SDK.deinit`, which cannot run while a
///   query holds its `SDK` (`performBlockingQuery` retains `self` across the
///   FFI call).
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_destroy(handle: *mut SDKHandle) {
    if !handle.is_null() {
        let _ = Box::from_raw(handle as *mut SDKWrapper);
    }
}

/// Get a raw pointer to the inner SDK struct from an SDK handle.
///
/// Returns an opaque pointer valid as long as the SDK handle is alive.
/// Used by platform-wallet-ffi to reach the `Sdk`, e.g. to create a
/// `PlatformWalletManager` or to fetch an identity's public keys.
///
/// # Safety
/// - `handle` must be a valid, non-null SDK handle.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_get_inner_sdk_ptr(
    handle: *const SDKHandle,
) -> *const std::os::raw::c_void {
    if handle.is_null() {
        return std::ptr::null();
    }
    let wrapper = &*(handle as *const SDKWrapper);
    &wrapper.sdk as *const dash_sdk::Sdk as *const std::os::raw::c_void
}

/// Set the quorum mode of the SDK's current context provider: Auto, SPV or
/// Trusted, see `ContextProviderMode`. Auto falls back to the trusted quorum
/// service for any Platform quorum key SPV cannot serve, so it is only as
/// strong as that service; SPV fails closed instead. Only a provider that
/// switches between quorum sources has one, such as the adaptive provider
/// `dash_sdk_create_adaptive` builds; any other refuses the change with
/// `InvalidParameter`, including the adaptive provider's replacement.
///
/// # Safety
/// `sdk_handle` must be a valid SDK handle for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_set_context_provider_mode(
    sdk_handle: *mut SDKHandle,
    mode: u8,
) -> DashSDKResult {
    if sdk_handle.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle is null".to_string(),
        ));
    }
    let mode = match ContextProviderMode::try_from(mode) {
        Ok(mode) => mode,
        Err(()) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid context provider mode: {mode}"),
            ));
        }
    };
    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let changed = match wrapper.sdk.context_provider() {
        Some(provider) => provider.set_quorum_mode(mode).map_err(|e| e.to_string()),
        None => Err("SDK has no context provider".to_string()),
    };
    match changed {
        Ok(()) => DashSDKResult::success(std::ptr::null_mut()),
        Err(message) => DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            message,
        )),
    }
}

/// What `dash_sdk_get_context_provider_source` returns for a provider that
/// does not say where its quorum keys come from.
const CUSTOM_QUORUM_SOURCE: u8 = 2;

/// The source `wrapper`'s quorum lookups ask first now, as the SDK's current
/// context provider reports it. `None` for a provider that does not say.
pub(crate) fn quorum_source(wrapper: &SDKWrapper) -> Option<QuorumKeySource> {
    let provider = wrapper.sdk.context_provider()?;
    // Evaluate readiness inside the SDK's multi-thread runtime so callers
    // outside Tokio (including Swift UI code) receive the live Auto source.
    wrapper.runtime.block_on(async { provider.quorum_source() })
}

/// Return the source the SDK's current context provider asks first for
/// quorum keys, for UI diagnostics: `0` trusted, `1` SPV, `2` a provider that
/// does not say, or a null handle. In Auto, a key SPV cannot serve still
/// comes from the trusted service while this reports SPV.
///
/// # Safety
/// `sdk_handle` must be a valid SDK handle for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_get_context_provider_source(sdk_handle: *const SDKHandle) -> u8 {
    if sdk_handle.is_null() {
        return CUSTOM_QUORUM_SOURCE;
    }
    let wrapper = &*(sdk_handle as *const SDKWrapper);
    // `QuorumKeySource` is `#[repr(u8)]` with the values documented above.
    quorum_source(wrapper).map_or(CUSTOM_QUORUM_SOURCE, |source| source as u8)
}

/// Register global context provider callbacks
///
/// This must be called before creating an SDK instance that needs Core SDK functionality.
/// The callbacks will be used by all SDK instances created after registration.
///
/// # Safety
/// - `callbacks` must contain valid function pointers that remain valid for the lifetime of the SDK
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_register_context_callbacks(
    callbacks: *const crate::context_callbacks::ContextProviderCallbacks,
) -> i32 {
    if callbacks.is_null() {
        return -1;
    }

    let callbacks = &*callbacks;
    match crate::context_callbacks::set_global_callbacks(
        crate::context_callbacks::ContextProviderCallbacks {
            core_handle: callbacks.core_handle,
            get_platform_activation_height: callbacks.get_platform_activation_height,
            get_quorum_public_key: callbacks.get_quorum_public_key,
        },
    ) {
        Ok(_) => 0,
        Err(_) => -1,
    }
}

/// Create a new SDK instance with explicit context callbacks
///
/// This is an alternative to registering global callbacks. The callbacks are used only for this SDK instance.
///
/// # Safety
/// - `config` must be a valid pointer to a DashSDKConfig structure
/// - `callbacks` must contain valid function pointers that remain valid for the lifetime of the SDK
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_create_with_callbacks(
    config: *const DashSDKConfig,
    callbacks: *const crate::context_callbacks::ContextProviderCallbacks,
) -> DashSDKResult {
    if config.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Config is null".to_string(),
        ));
    }

    if callbacks.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Callbacks is null".to_string(),
        ));
    }

    // Create extended config with callback-based context provider
    let callbacks = &*callbacks;
    let context_provider = crate::context_callbacks::CallbackContextProvider::new(
        crate::context_callbacks::ContextProviderCallbacks {
            core_handle: callbacks.core_handle,
            get_platform_activation_height: callbacks.get_platform_activation_height,
            get_quorum_public_key: callbacks.get_quorum_public_key,
        },
    );

    let wrapper = Box::new(ContextProviderWrapper::new(context_provider));
    let context_provider_handle = Box::into_raw(wrapper) as *mut ContextProviderHandle;

    // Read fields from the caller's config individually rather than copying
    // the struct (which would duplicate the raw `dapi_addresses` pointer).
    // The pointer is only borrowed for the duration of this call; the
    // downstream `dash_sdk_create_extended` reads and copies the string data
    // immediately before returning.
    let config_ref = &*config;
    let extended_config = DashSDKConfigExtended {
        base_config: DashSDKConfig {
            network: config_ref.network,
            dapi_addresses: config_ref.dapi_addresses,
            skip_asset_lock_proof_verification: config_ref.skip_asset_lock_proof_verification,
            request_retry_count: config_ref.request_retry_count,
            request_timeout_ms: config_ref.request_timeout_ms,
            quorum_url: config_ref.quorum_url,
            platform_version: config_ref.platform_version,
        },
        context_provider: context_provider_handle,
        core_sdk_handle: std::ptr::null_mut(),
    };

    // Use the extended creation function
    let result = dash_sdk_create_extended(&extended_config);

    // Reclaim the context provider wrapper - the SDK has already cloned what it needs
    // via `provider_wrapper.provider()` inside `dash_sdk_create_extended`.
    let _ = Box::from_raw(context_provider_handle as *mut ContextProviderWrapper);

    result
}

/// Get the current network the SDK is connected to
///
/// # Safety
/// - `handle` must be a valid pointer to an SDKHandle (or null, in which case a default is returned).
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_get_network(handle: *const SDKHandle) -> FFINetwork {
    if handle.is_null() {
        return FFINetwork::Mainnet;
    }

    let wrapper = &*(handle as *const SDKWrapper);
    wrapper.sdk.network.into()
}

/// The quorum service base URL of the devnet called `devnet_name`:
/// `https://quorums.<devnet_name>.networks.dash.org`, the URL the trusted
/// context provider uses for a named devnet. A name the provider refuses
/// (empty, characters other than letters, digits and hyphens, a leading or
/// trailing hyphen, or a reserved network name such as `mainnet`, which
/// would alias that network's quorum hostname) returns an
/// `InvalidParameter` error saying why. The string is freed with
/// `dash_sdk_string_free`.
///
/// # Safety
/// - `devnet_name` must be null or a valid pointer to a NUL-terminated C
///   string readable for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_devnet_quorum_base_url(
    devnet_name: *const std::os::raw::c_char,
) -> DashSDKResult {
    if devnet_name.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Devnet name is null".to_string(),
        ));
    }
    let name = match CStr::from_ptr(devnet_name).to_str() {
        Ok(name) => name,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Devnet name is not valid UTF-8: {e}"),
            ))
        }
    };
    let url =
        match rs_sdk_trusted_context_provider::get_quorum_base_url(Network::Devnet, Some(name)) {
            Ok(url) => url,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    e.to_string(),
                ))
            }
        };
    match std::ffi::CString::new(url) {
        Ok(url) => DashSDKResult::success_string(url.into_raw()),
        Err(e) => DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InternalError,
            e.to_string(),
        )),
    }
}

/// Add known contracts to the SDK's context provider
///
/// This registers data contracts with the SDK's current context provider
/// (`ContextProvider::register_data_contract`), so proofs over them verify
/// without network calls. The providers `dash_sdk_create_trusted`,
/// `dash_sdk_create_spv` and `dash_sdk_create_adaptive` build ignore a
/// contract older than the one they hold under the same id, so a stale stored
/// copy cannot replace a newer contract; one of an equal version replaces the
/// contract they hold. A provider that keeps no contracts ignores them all, and
/// the call still succeeds.
///
/// Each contract is read at the SDK's protocol version or, when that version
/// cannot read it, at the first later one that can
/// (`Sdk::read_stored_data_contract`), so contracts stored on an earlier run
/// load before the SDK has learned its network's version. The SDK's version
/// does not change. A contract an earlier version reads lacks what only a later
/// one knows: load the stored contracts again once the version is learned.
///
/// # Errors
/// - `SerializationError` when a contract cannot be read. Every other contract
///   of the call is registered all the same. The message has one entry for each
///   contract that was not, in input order and joined with `"; "`:
///   `Failed to deserialize contract {id}: {reason}`.
/// - `InvalidParameter` for a null argument, ids that are not UTF-8, or a number
///   of ids other than `contract_count`, and `InvalidState` for an SDK without a
///   context provider. Nothing is registered then.
///
/// # Safety
/// - `handle` must be a valid SDK handle
/// - `contract_ids` must be a valid comma-separated list of contract IDs
/// - `serialized_contracts` must be a valid pointer to an array of serialized contract data
/// - `contract_lengths` must be a valid pointer to an array of contract data lengths
/// - `contract_count` must match the actual number of contracts provided
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_add_known_contracts(
    handle: *const SDKHandle,
    contract_ids: *const std::os::raw::c_char,
    serialized_contracts: *const *const u8,
    contract_lengths: *const usize,
    contract_count: usize,
) -> DashSDKResult {
    if handle.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle is null".to_string(),
        ));
    }

    if contract_ids.is_null() || serialized_contracts.is_null() || contract_lengths.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Invalid parameters".to_string(),
        ));
    }

    let wrapper = &*(handle as *const SDKWrapper);

    let Some(provider) = wrapper.sdk.context_provider() else {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidState,
            "SDK has no context provider".to_string(),
        ));
    };

    // Parse contract IDs
    let ids_str = match CStr::from_ptr(contract_ids).to_str() {
        Ok(s) => s,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid contract IDs string: {}", e),
            ));
        }
    };

    let ids: Vec<&str> = ids_str.split(',').map(|s| s.trim()).collect();

    if ids.len() != contract_count {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            format!(
                "Contract ID count mismatch: expected {}, got {}",
                contract_count,
                ids.len()
            ),
        ));
    }

    // One unreadable contract must not cost the app the others it stored, so
    // the failures are collected and reported once every contract was tried
    let mut failures = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let contract_data =
            std::slice::from_raw_parts(*serialized_contracts.add(i), *contract_lengths.add(i));

        match wrapper.sdk.read_stored_data_contract(contract_data) {
            Ok(contract) => provider.register_data_contract(Arc::new(contract)),
            Err(e) => failures.push(format!("Failed to deserialize contract {}: {}", id, e)),
        }
    }

    eprintln!(
        "Registered {} of {} known contracts with the SDK's context provider",
        contract_count - failures.len(),
        contract_count
    );

    if !failures.is_empty() {
        let message = failures.join("; ");
        eprintln!("{}", message);
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::SerializationError,
            message,
        ));
    }

    DashSDKResult::success(std::ptr::null_mut())
}

/// Create a mock SDK instance with a dump directory (for offline testing)
///
/// # Safety
/// - `dump_dir` must be either null (no dumps) or a valid pointer to a NUL-terminated C string readable for the duration of the call.
/// - The returned handle must be destroyed using the SDK destroy function to avoid leaks.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_create_handle_with_mock(
    dump_dir: *const std::os::raw::c_char,
) -> *mut SDKHandle {
    create_handle_with_mock(dump_dir, None)
}

/// Give an offline mock a verified answer at the latest protocol version
/// for tests that need a network version before requesting address data.
/// Returns false for a null handle or a real network SDK.
///
/// # Safety
/// A non-null handle must remain a live SDK handle for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_mock_verify_latest_protocol_version(
    handle: *const SDKHandle,
) -> bool {
    let Some(wrapper) = handle.cast::<SDKWrapper>().as_ref() else {
        return false;
    };
    wrapper
        .sdk
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .is_ok()
}

/// [`dash_sdk_create_handle_with_mock`], with the SDK's protocol version seeded at
/// `initial_version` instead of the network default.
///
/// For tests that replay vectors recorded at a known protocol version; not part of the
/// C API.
///
/// # Safety
/// Same as [`dash_sdk_create_handle_with_mock`].
#[doc(hidden)]
pub unsafe fn create_mock_handle_with_initial_version(
    dump_dir: *const std::os::raw::c_char,
    initial_version: &'static PlatformVersion,
) -> *mut SDKHandle {
    create_handle_with_mock(dump_dir, Some(initial_version))
}

unsafe fn create_handle_with_mock(
    dump_dir: *const std::os::raw::c_char,
    initial_version: Option<&'static PlatformVersion>,
) -> *mut SDKHandle {
    // Create runtime
    let runtime = match Runtime::new() {
        Ok(rt) => rt,
        Err(_) => return std::ptr::null_mut(),
    };

    // Parse dump directory
    let dump_dir_str = if dump_dir.is_null() {
        ""
    } else {
        match CStr::from_ptr(dump_dir).to_str() {
            Ok(s) => s,
            Err(_) => return std::ptr::null_mut(),
        }
    };

    // Create mock SDK
    let mut builder = SdkBuilder::new_mock();

    if !dump_dir_str.is_empty() {
        let path = std::path::PathBuf::from(dump_dir_str);
        eprintln!(
            "🔵 dash_sdk_create_handle_with_mock: loading mock vectors from {}",
            path.display()
        );
        builder = builder.with_dump_dir(&path);
    }
    if let Some(version) = initial_version {
        builder = builder.with_initial_version(version);
    }

    // Build SDK inside the runtime context to satisfy any async initialization paths
    let _guard = runtime.enter();
    let sdk_result = builder.build();

    match sdk_result {
        Ok(sdk) => {
            let wrapper = Box::new(SDKWrapper::new(sdk, runtime));
            Box::into_raw(wrapper) as *mut SDKHandle
        }
        Err(e) => {
            eprintln!(
                "❌ dash_sdk_create_handle_with_mock: failed to build mock SDK: {}",
                e
            );
            std::ptr::null_mut()
        }
    }
}

#[cfg(test)]
mod trusted_provider_tests {
    use super::*;
    use dash_sdk::platform::ContextProvider;

    /// iOS and Android verify proofs with this provider. A quorum key newer
    /// than its cache must be fetched asynchronously by the SDK, never by
    /// blocking inside proof verification, whichever way the quorum URL was
    /// chosen. The future is not polled: no request is made.
    #[test]
    fn should_build_a_provider_that_fetches_missing_quorum_keys_asynchronously() {
        for quorum_url in [Some("http://127.0.0.1:1".to_string()), None] {
            let provider = build_trusted_provider(Network::Regtest, quorum_url.clone())
                .unwrap_or_else(|_| panic!("provider for {quorum_url:?}"));
            assert!(
                provider
                    .fetch_quorum_public_key(106, [0x11; 32], 1)
                    .is_some(),
                "provider for {quorum_url:?} must fetch asynchronously"
            );
        }
    }
}

#[cfg(test)]
mod fixed_provider_tests {
    use super::*;
    use crate::dash_sdk_error_free;
    use dash_context_provider::ContextProviderError;
    use dash_sdk::dpp::data_contract::accessors::v0::{
        DataContractV0Getters, DataContractV0Setters,
    };
    use dash_sdk::dpp::data_contract::TokenConfiguration;
    use dash_sdk::dpp::platform_value::string_encoding::Encoding;
    use dash_sdk::dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
    use dash_sdk::dpp::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };
    use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dash_sdk::dpp::version::PlatformVersion;
    use std::ffi::CString;

    fn config(network: Network, dapi: &CString, quorum_url: Option<&CString>) -> DashSDKConfig {
        DashSDKConfig {
            network: network.into(),
            dapi_addresses: dapi.as_ptr(),
            skip_asset_lock_proof_verification: false,
            request_retry_count: 1,
            request_timeout_ms: 1_000,
            quorum_url: quorum_url.map_or(std::ptr::null(), |url| url.as_ptr()),
            platform_version: 0,
        }
    }

    /// The DPNS contract under an id no system contract has, as
    /// `platform_version` holds it.
    fn app_contract_at(id_byte: u8, platform_version: &PlatformVersion) -> DataContract {
        let mut contract = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("DPNS contract");
        contract.set_id(Identifier::new([id_byte; 32]));
        contract
    }

    /// A strict SPV SDK on devnet with no quorum URL. Nothing connects; the
    /// DAPI address is only parsed.
    fn strict_spv_sdk_without_a_quorum_service() -> *mut SDKHandle {
        let dapi = CString::new("http://127.0.0.1:1").expect("address");
        let config = config(Network::Devnet, &dapi, None);

        let result = unsafe { dash_sdk_create_spv(&config) };
        if !result.error.is_null() {
            let message = unsafe { CStr::from_ptr((*result.error).message) }
                .to_string_lossy()
                .into_owned();
            unsafe { dash_sdk_error_free(result.error) };
            panic!("strict SPV SDK failed to build: {message}");
        }
        result.data as *mut SDKHandle
    }

    /// Strict SPV never asks the trusted quorum service, so building it must
    /// not need one: a devnet SDK without a quorum URL builds, it holds no
    /// trusted provider, and its provider has the SPV slot a wallet manager
    /// publishes into.
    #[test]
    fn should_build_a_strict_spv_sdk_without_a_quorum_service() {
        let handle = strict_spv_sdk_without_a_quorum_service();
        let wrapper = unsafe { &*(handle as *const SDKWrapper) };
        assert!(wrapper.trusted_provider.is_none());
        assert_eq!(wrapper.provider_kind, Some(FixedContextProviderKind::Spv));
        let provider = wrapper.sdk.context_provider().expect("provider");
        assert!(provider.spv_source_slot().is_some());
        assert_eq!(provider.quorum_source(), Some(QuorumKeySource::Spv));
        unsafe { dash_sdk_destroy(handle) };
    }

    /// The shielded anchor cache reuses a set only under a provider that
    /// reports its policy revision; an SDK the native apps build must keep
    /// reporting one, or every send silently refetches.
    #[test]
    fn should_report_a_policy_revision_for_every_fixed_provider_sdk() {
        let dapi = CString::new("http://127.0.0.1:1").expect("address");
        let quorum_url = CString::new("http://127.0.0.1:1").expect("quorum url");
        let config = config(Network::Regtest, &dapi, Some(&quorum_url));
        let constructors: [(
            &str,
            unsafe extern "C" fn(*const DashSDKConfig) -> DashSDKResult,
        ); 3] = [
            ("trusted", dash_sdk_create_trusted),
            ("spv", dash_sdk_create_spv),
            ("adaptive", dash_sdk_create_adaptive),
        ];
        for (kind, create) in constructors {
            let result = unsafe { create(&config) };
            assert!(result.error.is_null(), "{kind} SDK failed to build");
            let handle = result.data as *mut SDKHandle;
            let sdk = unsafe { &*(dash_sdk_get_inner_sdk_ptr(handle) as *const Sdk) };
            assert!(
                sdk.context_provider_arc().policy_revision().is_some(),
                "{kind} SDK reports no policy revision"
            );
            unsafe { dash_sdk_destroy(handle) };
        }
    }

    /// The contracts registered with a provider, which is how
    /// `dash_sdk_add_known_contracts` and the SDK add them, and the contracts
    /// it verifies proofs and answers the document FFIs with must be one set,
    /// for every provider kind; otherwise a preloaded contract is invisible
    /// to proof verification.
    #[test]
    fn should_serve_every_contract_registered_with_the_provider() {
        let dapi = CString::new("http://127.0.0.1:1").expect("address");
        let quorum_url = CString::new("http://127.0.0.1:1").expect("quorum url");
        for kind in [
            FixedContextProviderKind::Trusted,
            FixedContextProviderKind::Spv,
            FixedContextProviderKind::Adaptive,
        ] {
            let config = config(Network::Regtest, &dapi, Some(&quorum_url));
            let Ok(parts) = (unsafe { fixed_provider_parts(&config, Network::Regtest, kind) })
            else {
                panic!("{kind:?} provider failed to build");
            };

            let registered = Arc::new(app_contract_at(0x62, PlatformVersion::latest()));
            let registered_id = registered.id();
            parts.provider.register_data_contract(registered);
            assert!(
                parts
                    .provider
                    .get_data_contract(&registered_id, PlatformVersion::latest())
                    .expect("lookup")
                    .is_some(),
                "{kind:?} provider must serve a registered contract"
            );
        }
    }

    /// `dash_sdk_add_known_contracts` must reach the cache a strict SPV
    /// provider verifies proofs with; it has no trusted provider to fill.
    #[test]
    fn should_preload_contracts_into_a_strict_spv_sdk() {
        let handle = strict_spv_sdk_without_a_quorum_service();
        let wrapper = unsafe { &*(handle as *const SDKWrapper) };
        let version = wrapper.sdk.version();
        let mut contract =
            load_system_data_contract(SystemDataContract::DPNS, version).expect("DPNS contract");
        contract.set_id(Identifier::new([0x63; 32]));
        let id = contract.id();
        let bytes = contract
            .serialize_to_bytes_with_platform_version(version)
            .expect("serialized contract");
        let ids = CString::new(id.to_string(Encoding::Base58)).expect("contract id");
        let pointers = [bytes.as_ptr()];
        let lengths = [bytes.len()];

        let added = unsafe {
            dash_sdk_add_known_contracts(
                handle,
                ids.as_ptr(),
                pointers.as_ptr(),
                lengths.as_ptr(),
                1,
            )
        };
        assert!(added.error.is_null(), "preloading must succeed");
        let provider = wrapper.sdk.context_provider().expect("provider");
        assert!(provider
            .get_data_contract(&id, version)
            .expect("lookup")
            .is_some());
        unsafe { dash_sdk_destroy(handle) };
    }

    /// `contract` as an app stores it: its id and its bytes at `platform_version`.
    fn stored(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> (Identifier, Vec<u8>) {
        let bytes = contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("serialized contract");
        (contract.id(), bytes)
    }

    /// A stored contract no protocol version reads.
    fn unreadable(id_byte: u8) -> (Identifier, Vec<u8>) {
        (Identifier::new([id_byte; 32]), vec![0xFF; 64])
    }

    /// Hand `contracts` to `dash_sdk_add_known_contracts`: `Ok`, or the code
    /// and the message of its error.
    fn add_known_contracts(
        handle: *const SDKHandle,
        contracts: &[(Identifier, Vec<u8>)],
    ) -> Result<(), (DashSDKErrorCode, String)> {
        let ids: Vec<String> = contracts
            .iter()
            .map(|(id, _)| id.to_string(Encoding::Base58))
            .collect();
        let ids = CString::new(ids.join(",")).expect("contract ids");
        let pointers: Vec<*const u8> = contracts.iter().map(|(_, bytes)| bytes.as_ptr()).collect();
        let lengths: Vec<usize> = contracts.iter().map(|(_, bytes)| bytes.len()).collect();
        let result = unsafe {
            dash_sdk_add_known_contracts(
                handle,
                ids.as_ptr(),
                pointers.as_ptr(),
                lengths.as_ptr(),
                contracts.len(),
            )
        };
        if result.error.is_null() {
            return Ok(());
        }
        let code = unsafe { (*result.error).code };
        let message = unsafe { CStr::from_ptr((*result.error).message) }
            .to_string_lossy()
            .into_owned();
        unsafe { dash_sdk_error_free(result.error) };
        Err((code, message))
    }

    /// The version of the contract the SDK's provider holds under `id`.
    fn held_version(handle: *const SDKHandle, id: &Identifier) -> Option<u32> {
        let sdk = unsafe { &(*(handle as *const SDKWrapper)).sdk };
        sdk.context_provider()
            .expect("provider")
            .get_data_contract(id, sdk.version())
            .expect("lookup")
            .map(|contract| contract.version())
    }

    /// What the message of `dash_sdk_add_known_contracts` says of the contract
    /// `id`, up to the reason.
    fn failure_of(id: &Identifier) -> String {
        format!(
            "Failed to deserialize contract {}: ",
            id.to_string(Encoding::Base58)
        )
    }

    /// An app loads its stored contracts when it starts, before the SDK has
    /// learned the network's version. One stored in a form only a later
    /// version reads must load, and must not keep the others from loading.
    #[test]
    fn should_preload_a_contract_only_a_later_protocol_version_reads() {
        let handle = strict_spv_sdk_without_a_quorum_service();
        let sdk = unsafe { &(*(handle as *const SDKWrapper)).sdk };
        let start = sdk.version();
        assert_eq!(start.protocol_version, 14);
        let version_16 = PlatformVersion::get(16).expect("protocol version 16");
        let earlier = stored(&app_contract_at(0x66, start), start);
        let later = stored(&app_contract_at(0x67, version_16), version_16);
        assert!(
            DataContract::versioned_deserialize_untrusted(&later.1, false, start).is_err(),
            "protocol version 14 must refuse the second contract, or this tests nothing"
        );
        let contracts = [earlier, later];

        assert_eq!(add_known_contracts(handle, &contracts), Ok(()));

        for (id, _) in &contracts {
            assert!(held_version(handle, id).is_some(), "{id} must be held");
        }
        assert_eq!(sdk.version().protocol_version, 14);
        unsafe { dash_sdk_destroy(handle) };
    }

    #[test]
    fn should_preload_the_readable_contracts_around_an_unreadable_one() {
        let handle = strict_spv_sdk_without_a_quorum_service();
        let start = unsafe { &(*(handle as *const SDKWrapper)).sdk }.version();
        let first = stored(&app_contract_at(0x68, start), start);
        let bad = unreadable(0x69);
        let last = stored(&app_contract_at(0x6a, start), start);
        let (first_id, bad_id, last_id) = (first.0, bad.0, last.0);

        let (code, message) =
            add_known_contracts(handle, &[first, bad, last]).expect_err("one is unreadable");

        assert_eq!(code, DashSDKErrorCode::SerializationError);
        assert!(message.starts_with(&failure_of(&bad_id)), "{message}");
        for id in [&first_id, &last_id] {
            assert!(held_version(handle, id).is_some(), "{id} must be held");
            assert!(
                !message.contains(&id.to_string(Encoding::Base58)),
                "{message}"
            );
        }
        assert_eq!(held_version(handle, &bad_id), None);
        unsafe { dash_sdk_destroy(handle) };
    }

    #[test]
    fn should_name_every_contract_that_could_not_be_preloaded() {
        let handle = strict_spv_sdk_without_a_quorum_service();
        let start = unsafe { &(*(handle as *const SDKWrapper)).sdk }.version();
        let first_bad = unreadable(0x6b);
        let good = stored(&app_contract_at(0x6c, start), start);
        let second_bad = unreadable(0x6d);
        let (first_bad_id, good_id, second_bad_id) = (first_bad.0, good.0, second_bad.0);

        let (code, message) = add_known_contracts(handle, &[first_bad, good, second_bad])
            .expect_err("two are unreadable");

        assert_eq!(code, DashSDKErrorCode::SerializationError);
        assert!(message.starts_with(&failure_of(&first_bad_id)), "{message}");
        assert!(
            message.contains(&format!("; {}", failure_of(&second_bad_id))),
            "{message}"
        );
        assert!(held_version(handle, &good_id).is_some());
        unsafe { dash_sdk_destroy(handle) };
    }

    /// A host may load its stored contracts again once the SDK has learned the
    /// network's version. By then the provider can hold a newer contract than
    /// the stored copy, which must stay each time.
    #[test]
    fn should_keep_a_newer_contract_when_an_older_stored_copy_is_preloaded_again() {
        let handle = strict_spv_sdk_without_a_quorum_service();
        let start = unsafe { &(*(handle as *const SDKWrapper)).sdk }.version();
        let mut contract = app_contract_at(0x6e, start);
        let older = stored(&contract, start);
        let newer_version = contract.version() + 1;
        contract.set_version(newer_version);
        let newer = stored(&contract, start);
        assert_eq!(add_known_contracts(handle, &[newer]), Ok(()));

        let older = [older];
        for _ in 0..2 {
            assert_eq!(add_known_contracts(handle, &older), Ok(()));
            assert_eq!(held_version(handle, &older[0].0), Some(newer_version));
        }
        unsafe { dash_sdk_destroy(handle) };
    }

    /// A provider that says nothing about where its quorum keys come from.
    struct Silent;

    impl ContextProvider for Silent {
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
            Err(ContextProviderError::QuorumSourceUnavailable(
                "no quorum keys".to_string(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// An adaptive SDK on regtest. The DAPI address is only parsed, and the
    /// trusted provider's quorum prefetch fails against the loopback quorum
    /// URL; no test waits on it.
    fn adaptive_sdk() -> *mut SDKHandle {
        let dapi = CString::new("http://127.0.0.1:1").expect("address");
        let quorum_url = CString::new("http://127.0.0.1:1").expect("quorum url");
        let config = config(Network::Regtest, &dapi, Some(&quorum_url));
        let result = unsafe { dash_sdk_create_adaptive(&config) };
        assert!(result.error.is_null(), "adaptive SDK failed to build");
        result.data as *mut SDKHandle
    }

    /// Replace the provider of the SDK behind `handle` the way native code
    /// can: through the inner `Sdk` the handle hands out.
    fn replace_provider<C: ContextProvider + 'static>(handle: *mut SDKHandle, provider: C) {
        let sdk = unsafe { &*(dash_sdk_get_inner_sdk_ptr(handle) as *const Sdk) };
        sdk.set_context_provider(provider)
            .expect("a provider the SDK accepts");
    }

    /// Set `mode` through the FFI: `Ok` once applied, else the refusal's code.
    fn set_mode(handle: *mut SDKHandle, mode: ContextProviderMode) -> Result<(), DashSDKErrorCode> {
        let result = unsafe { dash_sdk_set_context_provider_mode(handle, mode as u8) };
        if result.error.is_null() {
            return Ok(());
        }
        let code = unsafe { (*result.error).code };
        unsafe { dash_sdk_error_free(result.error) };
        Err(code)
    }

    /// Once native code replaces the provider an adaptive SDK was built with,
    /// the source the FFI reports is the replacement's. An adaptive SDK left
    /// in SPV mode must not keep reporting SPV while trusted keys verify its
    /// proofs, and a provider that names no source is reported as custom,
    /// not as trusted.
    #[test]
    fn should_report_the_source_of_a_provider_set_after_build() {
        let handle = adaptive_sdk();
        assert_eq!(set_mode(handle, ContextProviderMode::Spv), Ok(()));
        assert_eq!(unsafe { dash_sdk_get_context_provider_source(handle) }, 1);

        let trusted =
            build_trusted_provider(Network::Regtest, Some("http://127.0.0.1:1".to_string()))
                .unwrap_or_else(|_| panic!("offline trusted provider"));
        replace_provider(handle, trusted);
        assert_eq!(unsafe { dash_sdk_get_context_provider_source(handle) }, 0);

        replace_provider(handle, Silent);
        assert_eq!(unsafe { dash_sdk_get_context_provider_source(handle) }, 2);
        unsafe { dash_sdk_destroy(handle) };
    }

    /// A mode change applies to the SDK's current provider. Once the adaptive
    /// provider is replaced by one with a single source, the change is
    /// refused: reporting success while changing the discarded provider
    /// would let a caller believe proofs now fail closed on SPV.
    #[test]
    fn should_refuse_a_mode_change_once_the_adaptive_provider_is_replaced() {
        let handle = adaptive_sdk();
        let trusted =
            build_trusted_provider(Network::Regtest, Some("http://127.0.0.1:1".to_string()))
                .unwrap_or_else(|_| panic!("offline trusted provider"));
        replace_provider(handle, trusted);

        assert_eq!(
            set_mode(handle, ContextProviderMode::Spv),
            Err(DashSDKErrorCode::InvalidParameter),
            "a single-source provider has no mode to change"
        );
        assert_eq!(unsafe { dash_sdk_get_context_provider_source(handle) }, 0);
        unsafe { dash_sdk_destroy(handle) };
    }

    /// Preloaded contracts go to the provider that verifies the SDK's proofs
    /// now. Preloading into the cache the FFI built would leave the
    /// replacement unable to verify proofs over them.
    #[test]
    fn should_preload_contracts_into_a_provider_set_after_build() {
        let handle = adaptive_sdk();
        let replacement_contracts = Arc::new(LocalContextResolver::new());
        replace_provider(
            handle,
            SpvContextProvider::new(
                Arc::clone(&replacement_contracts) as Arc<dyn ContractSource>,
                Network::Regtest,
            ),
        );
        let version = unsafe { &*(dash_sdk_get_inner_sdk_ptr(handle) as *const Sdk) }.version();
        let mut contract =
            load_system_data_contract(SystemDataContract::DPNS, version).expect("DPNS contract");
        contract.set_id(Identifier::new([0x64; 32]));
        let id = contract.id();
        let bytes = contract
            .serialize_to_bytes_with_platform_version(version)
            .expect("serialized contract");
        let ids = CString::new(id.to_string(Encoding::Base58)).expect("contract id");
        let pointers = [bytes.as_ptr()];
        let lengths = [bytes.len()];

        let added = unsafe {
            dash_sdk_add_known_contracts(
                handle,
                ids.as_ptr(),
                pointers.as_ptr(),
                lengths.as_ptr(),
                1,
            )
        };
        assert!(added.error.is_null(), "preloading must succeed");
        assert!(
            replacement_contracts
                .data_contract(&id, version)
                .expect("lookup")
                .is_some(),
            "the contract must reach the provider set after build"
        );
        unsafe { dash_sdk_destroy(handle) };
    }

    /// A strict SPV SDK has no mode: every change, Trusted included, is
    /// refused, so nothing reaching it through the FFI can turn it onto
    /// trusted quorum keys.
    #[test]
    fn should_refuse_every_mode_change_on_a_strict_spv_sdk() {
        let handle = strict_spv_sdk_without_a_quorum_service();
        for mode in [
            ContextProviderMode::Auto,
            ContextProviderMode::Spv,
            ContextProviderMode::Trusted,
        ] {
            assert_eq!(
                set_mode(handle, mode),
                Err(DashSDKErrorCode::InvalidParameter),
                "{mode:?}"
            );
        }
        assert_eq!(unsafe { dash_sdk_get_context_provider_source(handle) }, 1);
        unsafe { dash_sdk_destroy(handle) };
    }

    /// Preloading into a provider that keeps no contracts, such as a callback
    /// or mock provider, succeeds and changes nothing: its own lookups decide
    /// what it serves.
    #[test]
    fn should_succeed_preloading_into_a_provider_that_keeps_no_contracts() {
        let wrapper = SDKWrapper::new_mock();
        let version = wrapper.sdk.version();
        let mut contract =
            load_system_data_contract(SystemDataContract::DPNS, version).expect("DPNS contract");
        contract.set_id(Identifier::new([0x65; 32]));
        let id = contract.id();
        let bytes = contract
            .serialize_to_bytes_with_platform_version(version)
            .expect("serialized contract");
        let handle = Box::into_raw(Box::new(wrapper)) as *mut SDKHandle;
        replace_provider(handle, Silent);
        let ids = CString::new(id.to_string(Encoding::Base58)).expect("contract id");
        let pointers = [bytes.as_ptr()];
        let lengths = [bytes.len()];

        let added = unsafe {
            dash_sdk_add_known_contracts(
                handle,
                ids.as_ptr(),
                pointers.as_ptr(),
                lengths.as_ptr(),
                1,
            )
        };
        assert!(added.error.is_null(), "preloading must succeed");
        let wrapper = unsafe { &*(handle as *const SDKWrapper) };
        assert!(
            matches!(wrapper.data_contract(&id), Err(FFIError::InternalError(_))),
            "a provider that keeps no contracts serves none"
        );
        unsafe { dash_sdk_destroy(handle) };
    }
}

#[cfg(test)]
mod devnet_quorum_base_url_tests {
    use super::*;
    use crate::dash_sdk_error_free;
    use std::ffi::CString;

    /// The devnet URL from `dash_sdk_devnet_quorum_base_url`, or its error
    /// code and message.
    fn devnet_quorum_base_url(name: &str) -> Result<String, (DashSDKErrorCode, String)> {
        let name = CString::new(name).expect("test names have no NUL");
        call(name.as_ptr())
    }

    /// Call the C entry point on a raw pointer, freeing what it returns.
    fn call(name: *const std::os::raw::c_char) -> Result<String, (DashSDKErrorCode, String)> {
        let result = unsafe { dash_sdk_devnet_quorum_base_url(name) };
        if result.error.is_null() {
            let url = unsafe { CStr::from_ptr(result.data as *const std::os::raw::c_char) }
                .to_string_lossy()
                .into_owned();
            unsafe { crate::dash_sdk_string_free(result.data as *mut std::os::raw::c_char) };
            Ok(url)
        } else {
            let code = unsafe { (*result.error).code };
            let message = unsafe { CStr::from_ptr((*result.error).message) }
                .to_string_lossy()
                .into_owned();
            unsafe { dash_sdk_error_free(result.error) };
            Err((code, message))
        }
    }

    #[test]
    fn should_return_the_quorum_url_of_a_named_devnet() {
        assert_eq!(
            devnet_quorum_base_url("palmatum").as_deref(),
            Ok("https://quorums.palmatum.networks.dash.org")
        );
    }

    #[test]
    fn should_refuse_a_devnet_name_that_aliases_another_network_or_breaks_the_url() {
        for name in [
            "",
            "mainnet",
            "Testnet",
            "local",
            "-palmatum",
            "palm.atum",
            "a/b",
            "\u{FF4D}\u{FF41}\u{FF49}\u{FF4E}\u{FF4E}\u{FF45}\u{FF54}",
        ] {
            assert_eq!(
                devnet_quorum_base_url(name).map_err(|(code, _)| code),
                Err(DashSDKErrorCode::InvalidParameter),
                "{name:?} must be refused as an invalid parameter"
            );
        }
    }

    #[test]
    fn should_refuse_a_null_devnet_name() {
        assert_eq!(
            call(std::ptr::null()).map_err(|(code, _)| code),
            Err(DashSDKErrorCode::InvalidParameter)
        );
    }

    #[test]
    fn should_refuse_a_devnet_name_that_is_not_utf8() {
        let bytes: &[u8] = b"palm\xFFatum\0";
        assert_eq!(
            call(bytes.as_ptr().cast()).map_err(|(code, _)| code),
            Err(DashSDKErrorCode::InvalidParameter)
        );
    }
}
