//! FFI bindings for PlatformWalletManager's SPV runtime.

use std::ffi::{CStr, CString};
use std::net::SocketAddr;
use std::os::raw::c_char;

use dashcore::sml::llmq_type::LlmqDevnetParams;
use dashcore::PubkeyHash;
use platform_wallet::spv::{
    ClientConfig, DevnetConfig, ProgressPercentage, SpvPeerNodeType, SpvRuntime, SyncProgress,
    SyncState,
};
use platform_wallet::PlatformWalletError;
use std::sync::Arc;

use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::{FFINetwork, IdentifierArray};
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};

pub const SPV_SYNC_STATE_WAIT_FOR_EVENTS: u32 = 0;
pub const SPV_SYNC_STATE_WAITING_FOR_CONNECTIONS: u32 = 1;
pub const SPV_SYNC_STATE_SYNCING: u32 = 2;
pub const SPV_SYNC_STATE_SYNCED: u32 = 3;
pub const SPV_SYNC_STATE_ERROR: u32 = 4;

/// Flattened sync progress summary for FFI.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FFISpvSyncProgress {
    pub overall_state: u32,
    pub overall_percentage: f64,

    pub has_headers: bool,
    pub headers_state: u32,
    pub headers_current: u32,
    pub headers_target: u32,
    pub headers_percentage: f64,

    pub has_filter_headers: bool,
    pub filter_headers_state: u32,
    pub filter_headers_current: u32,
    pub filter_headers_target: u32,
    pub filter_headers_percentage: f64,

    pub has_filters: bool,
    pub filters_state: u32,
    pub filters_current: u32,
    pub filters_target: u32,
    pub filters_percentage: f64,

    pub has_masternodes: bool,
    pub masternodes_state: u32,
    pub masternodes_current: u32,
    pub masternodes_target: u32,
    pub masternodes_percentage: f64,
}

impl Default for FFISpvSyncProgress {
    fn default() -> Self {
        Self {
            overall_state: SPV_SYNC_STATE_WAIT_FOR_EVENTS,
            overall_percentage: 0.0,
            has_headers: false,
            headers_state: SPV_SYNC_STATE_WAIT_FOR_EVENTS,
            headers_current: 0,
            headers_target: 0,
            headers_percentage: 0.0,
            has_filter_headers: false,
            filter_headers_state: SPV_SYNC_STATE_WAIT_FOR_EVENTS,
            filter_headers_current: 0,
            filter_headers_target: 0,
            filter_headers_percentage: 0.0,
            has_filters: false,
            filters_state: SPV_SYNC_STATE_WAIT_FOR_EVENTS,
            filters_current: 0,
            filters_target: 0,
            filters_percentage: 0.0,
            has_masternodes: false,
            masternodes_state: SPV_SYNC_STATE_WAIT_FOR_EVENTS,
            masternodes_current: 0,
            masternodes_target: 0,
            masternodes_percentage: 0.0,
        }
    }
}

fn state_to_u32(s: SyncState) -> u32 {
    match s {
        SyncState::WaitForEvents => SPV_SYNC_STATE_WAIT_FOR_EVENTS,
        SyncState::WaitingForConnections => SPV_SYNC_STATE_WAITING_FOR_CONNECTIONS,
        SyncState::Syncing => SPV_SYNC_STATE_SYNCING,
        SyncState::Synced => SPV_SYNC_STATE_SYNCED,
        SyncState::Error => SPV_SYNC_STATE_ERROR,
    }
}

#[allow(clippy::field_reassign_with_default)]
fn progress_to_ffi(p: &SyncProgress) -> FFISpvSyncProgress {
    let mut out = FFISpvSyncProgress::default();
    out.overall_state = state_to_u32(p.state());
    out.overall_percentage = p.percentage();

    if let Ok(h) = p.headers() {
        out.has_headers = true;
        out.headers_state = state_to_u32(h.state());
        out.headers_current = h.current_height();
        out.headers_target = h.target_height();
        out.headers_percentage = h.percentage();
    }
    if let Ok(fh) = p.filter_headers() {
        out.has_filter_headers = true;
        out.filter_headers_state = state_to_u32(fh.state());
        out.filter_headers_current = fh.current_height();
        out.filter_headers_target = fh.target_height();
        out.filter_headers_percentage = fh.percentage();
    }
    if let Ok(fl) = p.filters() {
        out.has_filters = true;
        out.filters_state = state_to_u32(fl.state());
        out.filters_current = fl.current_height();
        out.filters_target = fl.target_height();
        out.filters_percentage = fl.percentage();
    }
    if let Ok(mn) = p.masternodes() {
        out.has_masternodes = true;
        out.masternodes_state = state_to_u32(mn.state());
        out.masternodes_current = mn.current_height();
        out.masternodes_target = mn.target_height();
        out.masternodes_percentage = if mn.target_height() == 0 {
            0.0
        } else {
            (mn.current_height() as f64 / mn.target_height() as f64).min(1.0)
        };
    }

    out
}

/// Poll the current sync progress.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_sync_progress(
    handle: Handle,
    out_progress: *mut FFISpvSyncProgress,
) -> PlatformWalletFFIResult {
    check_ptr!(out_progress);

    // Look the runtime up under the registry guard, but wait on it outside:
    // the wait parks the caller (the SPV client lock is held across start,
    // stop and block processing), and a registry read guard held across it
    // would stall `platform_wallet_manager_destroy` (a registry write) and,
    // through parking_lot's writer preference, every other registry reader.
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.spv_arc());
    let spv = unwrap_option_or_return!(option);
    let progress = block_on_worker(async move { spv.sync_progress().await });
    *out_progress = match progress {
        Some(p) => progress_to_ffi(&p),
        None => FFISpvSyncProgress::default(),
    };
    PlatformWalletFFIResult::ok()
}

/// The proTxHashes of every masternode in the accepted local deterministic
/// masternode list whose voting key hash matches the 20-byte `voting_key_id`.
///
/// Replaces dashj's `MasternodeListManager.getMasternodesByVotingKey(...)`,
/// the lookup contested-username voting uses. On success `*out_array` owns a
/// flat `[[u8; 32]]` of `count` proTxHashes (internal byte order), which the
/// caller must release via [`crate::platform_wallet_identifier_array_free`].
/// Returns `ErrorMasternodeListUnavailable` with the SPV reason if the list
/// is unavailable or fails the sync, header lag or tip time checks.
/// Only a successful read with no matching entry returns `ok()` with the
/// empty `(null, 0)` sentinel.
///
/// # Safety
/// - `voting_key_id` must point at 20 readable bytes.
/// - `out_array` must be a valid `*mut IdentifierArray`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_masternodes_by_voting_key(
    handle: Handle,
    voting_key_id: *const u8,
    out_array: *mut IdentifierArray,
) -> PlatformWalletFFIResult {
    // Validate and publish the sentinel BEFORE any other guard. `check_ptr!`
    // returns early, so validating `voting_key_id` first meant a null input
    // pointer returned `ErrorNullPointer` with `*out_array` still holding
    // whatever the caller's stack had — breaking this function's documented
    // promise that the out-param is initialized on every path. A C or Swift
    // caller that frees unconditionally would then hand
    // `platform_wallet_identifier_array_free` an arbitrary pointer
    // (dashpay/platform#4258 review).
    check_ptr!(out_array);
    *out_array = IdentifierArray::empty();
    check_ptr!(voting_key_id);

    let key_bytes: [u8; 20] = std::ptr::read(voting_key_id as *const [u8; 20]);
    let voting_key = PubkeyHash::from_byte_array(key_bytes);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager
            .spv()
            .masternodes_by_voting_key_blocking(&voting_key)
    });
    let read = unwrap_option_or_return!(option);
    let hashes = unwrap_result_or_return!(read);
    *out_array = IdentifierArray::from_hashes(hashes);
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod masternodes_by_voting_key_tests {
    use super::*;
    use crate::error::platform_wallet_ffi_result_free;
    use platform_wallet::spv::MasternodeListNotCurrentError;

    /// The function documents that `*out_array` is initialized on EVERY path.
    /// A null `voting_key_id` must therefore still leave the sentinel behind:
    /// a C or Swift caller that frees unconditionally on error would otherwise
    /// hand `platform_wallet_identifier_array_free` whatever its uninitialized
    /// stack slot happened to hold (dashpay/platform#4258 review).
    #[test]
    fn null_input_pointer_still_initializes_the_out_param() {
        // Pre-poison the out-param the way an uninitialized C local looks:
        // non-null pointer, non-zero count. If the guard order regresses, this
        // survives the call and a cleanup-on-error caller frees it.
        let mut out = IdentifierArray {
            items: 0xdead_beef_usize as *mut [u8; 32],
            count: 9,
        };

        let mut result = unsafe {
            platform_wallet_manager_masternodes_by_voting_key(0, std::ptr::null(), &mut out)
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(
            out.items.is_null() && out.count == 0,
            "the empty sentinel must be published before the input-pointer \
             guard returns (got items={:?}, count={})",
            out.items,
            out.count,
        );

        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    #[test]
    fn should_return_the_spv_reason_and_empty_sentinel_when_the_lookup_fails() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(crate::test_fixtures::mock_manager());
        let mut out = IdentifierArray::empty();
        let key = [7u8; 20];

        let mut result = unsafe {
            platform_wallet_manager_masternodes_by_voting_key(handle, key.as_ptr(), &mut out)
        };

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorMasternodeListUnavailable
        );
        assert!(out.items.is_null() && out.count == 0);
        assert!(!result.message.is_null());
        let message = unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
        assert!(
            message.contains(&MasternodeListNotCurrentError::NotRunning.to_string()),
            "{message}"
        );
    }

    /// A null `out_array` has nowhere to publish the sentinel, so it must be
    /// rejected — and must not be dereferenced on the way out.
    #[test]
    fn null_out_param_is_rejected() {
        let mut result = unsafe {
            let key = [0u8; 20];
            platform_wallet_manager_masternodes_by_voting_key(0, key.as_ptr(), std::ptr::null_mut())
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }
}

pub const SPV_PEER_NODE_TYPE_UNKNOWN: u32 = 0;
pub const SPV_PEER_NODE_TYPE_NORMAL: u32 = 1;
pub const SPV_PEER_NODE_TYPE_MASTERNODE: u32 = 2;
pub const SPV_PEER_NODE_TYPE_EVONODE: u32 = 3;

/// One connected SPV peer, classified against the masternode list.
///
/// `address` is a heap-owned NUL-terminated `ip:port` string, freed by
/// the paired [`platform_wallet_manager_spv_connected_peers_free`].
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FFISpvPeerInfo {
    /// Heap-owned `ip:port` string. Always non-null on a successful row.
    pub address: *mut c_char,
    /// One of the `SPV_PEER_NODE_TYPE_*` constants.
    pub node_type: u32,
}

fn peer_node_type_to_u32(node_type: SpvPeerNodeType) -> u32 {
    match node_type {
        SpvPeerNodeType::Unknown => SPV_PEER_NODE_TYPE_UNKNOWN,
        SpvPeerNodeType::Normal => SPV_PEER_NODE_TYPE_NORMAL,
        SpvPeerNodeType::Masternode => SPV_PEER_NODE_TYPE_MASTERNODE,
        SpvPeerNodeType::Evonode => SPV_PEER_NODE_TYPE_EVONODE,
    }
}

/// Snapshot of the peers the SPV client is currently connected to, each
/// classified against the masternode list (`SPV_PEER_NODE_TYPE_UNKNOWN`
/// while the masternode list hasn't synced yet).
///
/// On success `*out_entries` points at a heap-owned `[FFISpvPeerInfo]`
/// of length `*out_count`; the caller must release it via
/// [`platform_wallet_manager_spv_connected_peers_free`]. No connected
/// peers (or a stopped client) returns `ok()` with
/// `*out_entries = null`, `*out_count = 0`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_spv_connected_peers(
    handle: Handle,
    out_entries: *mut *const FFISpvPeerInfo,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_entries);
    check_ptr!(out_count);
    *out_entries = std::ptr::null();
    *out_count = 0;

    // Waited on outside the registry guard — see `platform_wallet_manager_sync_progress`.
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.spv_arc());
    let spv = unwrap_option_or_return!(option);
    let peers = block_on_worker(async move { spv.connected_peers().await });
    if peers.is_empty() {
        return PlatformWalletFFIResult::ok();
    }

    let entries: Vec<FFISpvPeerInfo> = peers
        .into_iter()
        .filter_map(|peer| {
            let address = CString::new(peer.address.to_string()).ok()?;
            Some(FFISpvPeerInfo {
                address: address.into_raw(),
                node_type: peer_node_type_to_u32(peer.node_type),
            })
        })
        .collect();
    let count = entries.len();
    *out_entries = Box::into_raw(entries.into_boxed_slice()) as *const _;
    *out_count = count;
    PlatformWalletFFIResult::ok()
}

/// Release a peer list returned by
/// [`platform_wallet_manager_spv_connected_peers`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_spv_connected_peers_free(
    entries: *mut FFISpvPeerInfo,
    count: usize,
) {
    if entries.is_null() || count == 0 {
        return;
    }
    // Walk every row first to release its heap-owned `address` string
    // before reclaiming the parent slice.
    let slice = std::slice::from_raw_parts(entries, count);
    for entry in slice {
        if !entry.address.is_null() {
            let _ = CString::from_raw(entry.address);
        }
    }
    let _ = Box::from_raw(std::ptr::slice_from_raw_parts_mut(entries, count));
}

/// Whether SPV sync is running or starting. `false` once background sync has
/// failed. Never blocks, so an event callback may call it.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_spv_is_running(
    handle: Handle,
    out_running: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_running);
    let option =
        PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.spv().is_running());
    *out_running = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Read the unix-seconds block time of the SPV header storage's
/// current tip. Useful as a "is core producing blocks?" indicator —
/// a stale value across multiple polls means the chain has stalled.
///
/// `*out_unix_seconds` is set to `0` when the SPV client isn't
/// running, no headers have been stored yet, or the tip header
/// can't be read for any reason. The function still returns
/// success in those cases — `0` is the in-band sentinel.
///
/// # Safety
/// - `out_unix_seconds` must be writable for one `u64` value.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_spv_tip_unix_seconds(
    handle: Handle,
    out_unix_seconds: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(out_unix_seconds);
    // Waited on outside the registry guard — see `platform_wallet_manager_sync_progress`.
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.spv_arc());
    let spv = unwrap_option_or_return!(option);
    let tip = block_on_worker(async move { spv.tip_block_time().await });
    *out_unix_seconds = tip.map(|t| t as u64).unwrap_or(0);
    PlatformWalletFFIResult::ok()
}

/// Start SPV sync in the background.
///
/// `data_dir` is the SPV storage directory. The wallet also keeps one small
/// file beside it, `<data_dir>.scan-check`; a host that removes the directory
/// by itself leaves that file in place while it keeps the wallets.
///
/// `network` must be the manager's network, its SDK's: the manager serves
/// that SDK's SPV quorum keys from this client. Another network is refused
/// with `ErrorInvalidParameter`.
///
/// `enable_masternodes` is NOT a caller knob: platform-wallet always
/// needs `ChainLockManager` + `InstantSendManager` running so
/// asset-lock proofs can resolve via the `CLSig` / `ISLock` P2P
/// messages. Disabling masternode sync silently breaks
/// `AssetLockManager::wait_for_proof`, which is a published feature.
/// Hardcoded to `true` here; if a future caller has a real reason to
/// run SPV without masternode sync, it can construct the wallet
/// manager without the asset-lock path instead.
///
/// Devnet support:
/// - `devnet_name` must be set (non-null) when `network == Devnet` and
///   must be null on every other network. When set, the SPV user agent
///   is rewritten to embed the `devnet.devnet-<name>` substring Dash
///   Core peers gate inbound devnet handshakes on (matches the format
///   the `dash-spv` binary uses).
/// - `llmq_devnet_size` / `llmq_devnet_threshold` mirror Dash Core's
///   `-llmqdevnetparams=<size>:<threshold>`. Both zero means "no
///   override". Setting one without the other, or setting them on a
///   non-devnet network, is rejected.
#[no_mangle]
#[allow(clippy::field_reassign_with_default)]
pub unsafe extern "C" fn platform_wallet_manager_spv_start(
    handle: Handle,
    data_dir: *const c_char,
    network: FFINetwork,
    user_agent: *const c_char,
    peers: *const *const c_char,
    peer_count: usize,
    restrict_to_configured_peers: bool,
    start_from_height: u32,
    devnet_name: *const c_char,
    llmq_devnet_size: u32,
    llmq_devnet_threshold: u32,
) -> PlatformWalletFFIResult {
    check_ptr!(data_dir);
    let data_dir_str = unwrap_result_or_return!(CStr::from_ptr(data_dir).to_str()).to_string();
    let mut user_agent_str = if user_agent.is_null() {
        None
    } else {
        Some(unwrap_result_or_return!(CStr::from_ptr(user_agent).to_str()).to_string())
    };

    let net: crate::types::Network = network.into();

    let devnet_name_str = if devnet_name.is_null() {
        None
    } else {
        Some(unwrap_result_or_return!(CStr::from_ptr(devnet_name).to_str()).to_string())
    };

    if net == crate::types::Network::Devnet && devnet_name_str.is_none() {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "devnet_name is required when network=Devnet",
        );
    }
    if net != crate::types::Network::Devnet && devnet_name_str.is_some() {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "devnet_name is only valid on devnet",
        );
    }
    // Reject empty / any-whitespace / `/`-containing names synchronously
    // here rather than letting `DevnetConfig::validate` surface them
    // asynchronously from `spawn_in_background`. Mirrors
    // `DevnetConfig::validate` (which only checks empty + `/`) and
    // additionally rejects any whitespace — leading, trailing, or
    // interior — so callers without a pre-filter (other language
    // bindings, integration tests) can't produce a malformed
    // `(devnet.devnet- foo )` user agent that Dash Core peers silently
    // drop. Rejecting (rather than auto-trimming) keeps the rule
    // deterministic and avoids the Unicode-whitespace asymmetry
    // between `str::trim` and Swift's `CharacterSet.whitespaces`.
    if let Some(name) = devnet_name_str.as_deref() {
        if name.is_empty() {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "devnet_name must not be empty",
            );
        }
        if name.chars().any(char::is_whitespace) {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "devnet_name must not contain whitespace",
            );
        }
        if name.contains('/') {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "devnet_name must not contain '/'",
            );
        }
    }
    if (llmq_devnet_size > 0) ^ (llmq_devnet_threshold > 0) {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "llmq_devnet_size and llmq_devnet_threshold must both be set or both zero",
        );
    }
    if llmq_devnet_size > 0 && net != crate::types::Network::Devnet {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "llmq_devnet_params is only valid on devnet",
        );
    }
    let (Ok(llmq_devnet_size), Ok(llmq_devnet_threshold)) = (
        u16::try_from(llmq_devnet_size),
        u16::try_from(llmq_devnet_threshold),
    ) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "llmq_devnet_size and llmq_devnet_threshold must fit in 16 bits",
        );
    };

    // Dash Core devnet peers disconnect any inbound connection whose
    // user agent doesn't contain `devnet.devnet-<name>`. Rebuild the
    // user agent to embed the substring while keeping whatever base
    // the caller (or our default) provided. Mirrors the dash-spv
    // binary's `/dash-spv:VERSION(devnet.devnet-NAME)/` format.
    if let Some(name) = devnet_name_str.as_deref() {
        let base = user_agent_str
            .clone()
            .unwrap_or_else(|| format!("platform-wallet-ffi:{}", env!("CARGO_PKG_VERSION")));
        user_agent_str = Some(format!("/{base}(devnet.devnet-{name})/"));
    }

    let mut peer_list: Vec<String> = Vec::new();
    if !peers.is_null() && peer_count > 0 {
        for i in 0..peer_count {
            let p = *peers.add(i);
            if p.is_null() {
                continue;
            }
            if let Ok(s) = CStr::from_ptr(p).to_str() {
                peer_list.push(s.to_string());
            }
        }
    }

    let mut config = ClientConfig::default();
    config.network = net;
    config.storage_path = std::path::PathBuf::from(&data_dir_str);
    if let Some(ua) = user_agent_str {
        config.user_agent = ua;
    }
    if start_from_height > 0 {
        config.start_from_height = Some(start_from_height);
    }
    // Asset-lock proof acquisition (`AssetLockManager::wait_for_proof`)
    // depends on `CLSig` / `ISLock` P2P messages reaching the wallet,
    // which only happens when `ChainLockManager` + `InstantSendManager`
    // are spawned (see dash-spv/src/client/lifecycle.rs). Hardcode
    // here so trusted-SDK callers (who'd otherwise disable masternode
    // sync) don't silently break asset-lock-funded identity
    // registration.
    config.enable_masternodes = true;
    config.restrict_to_configured_peers = restrict_to_configured_peers;
    // Decoding only: every address that parses is passed on, and what a
    // given list means for the client is decided in `platform-wallet`.
    config.peers = decoded_peers(&peer_list);
    // Peers were given and none could be decoded. Passed on, that would be
    // an empty list, which is how a host asks for an offline start: only
    // this boundary can still tell the two apart, so it refuses here.
    // "Given" is the caller's count, so entries skipped above (null, not
    // UTF-8) still count as given.
    let peers_given = !peers.is_null() && peer_count > 0;
    if restrict_to_configured_peers && peers_given && config.peers.is_empty() {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!(
                "no usable SPV peer: restrict_to_configured_peers needs at least one IP:port \
                 address, and none of the {peer_count} given is one{}",
                peer_examples(&peer_list)
            ),
        );
    }
    if let Some(name) = devnet_name_str.as_deref() {
        let mut devnet = DevnetConfig::new(name);
        if llmq_devnet_size > 0 {
            devnet.llmq_params = Some(LlmqDevnetParams {
                size: llmq_devnet_size,
                threshold: llmq_devnet_threshold,
            });
        }
        config.devnet = Some(devnet);
    }

    start_spv_outside_registry(handle, move |spv, still_owned| {
        block_on_worker(async move { spv.start_and_spawn(config, still_owned).await })
    })
}

/// How many refused peers an error message quotes, and how much of each.
const MAX_PEER_EXAMPLES: usize = 3;
const MAX_PEER_EXAMPLE_CHARS: usize = 64;

/// The first few of `peer_list`, each cut short, for an error message. The
/// entries come from the host (or a service it asked), so the message must
/// not grow with them.
fn peer_examples(peer_list: &[String]) -> String {
    let shown: Vec<String> = peer_list
        .iter()
        .take(MAX_PEER_EXAMPLES)
        .map(|peer| peer.chars().take(MAX_PEER_EXAMPLE_CHARS).collect())
        .collect();
    if shown.is_empty() {
        String::new()
    } else {
        format!(", for example {shown:?}")
    }
}

/// The entries of `peer_list` that are an `IP:port` address. Hostnames are
/// skipped: the SPV client takes socket addresses only.
fn decoded_peers(peer_list: &[String]) -> Vec<SocketAddr> {
    peer_list
        .iter()
        .filter_map(|peer| peer.parse::<SocketAddr>().ok())
        .collect()
}

/// Run `run_start` on `handle`'s SPV runtime with the handle registry
/// released.
///
/// The runtime is looked up under the registry guard, but the start runs
/// outside it — see `platform_wallet_manager_sync_progress`. The start opens
/// the SPV disk store, which can run a one-time storage migration taking
/// many seconds; a registry read guard held across it would stall every
/// `platform_wallet_manager_create` (a registry write) and, through
/// parking_lot's writer preference, every other registry reader for that
/// long — a host that frees its main thread during the start would park it
/// again on the first other manager it configures.
///
/// With the guard dropped during the start, `platform_wallet_manager_destroy`
/// may have removed the handle and torn the manager down meanwhile, and a run
/// loop published then would run for a client nothing can stop any more. So
/// `run_start` receives `still_owned`, an owner check it must run between the
/// client's construction and the run loop's publication —
/// `SpvRuntime::start_and_spawn` runs it under its shutdown lock, which also
/// keeps a concurrent native stop from slipping in between the two — and
/// reports `Ok(false)` when the owner is gone: the runtime stopped the client
/// it had built, and the call fails with `ErrorInvalidHandle`.
///
/// `still_owned` reads the runtime's owner flag (`destroy` sets it before the
/// teardown's SPV stop), never the registry: a registry read under the
/// shutdown lock would cycle with a native stop that holds the registry's
/// read guard while it waits for that lock, once a registry writer (a manager
/// create or destroy) is queued and parking_lot makes every new reader wait
/// behind it.
///
/// `run_start` is the native start for the FFI entry point; the tests inject
/// a gated one so the registry release and the destroyed-handle branch are
/// covered without a network.
fn start_spv_outside_registry<F>(handle: Handle, run_start: F) -> PlatformWalletFFIResult
where
    F: FnOnce(
        Arc<SpvRuntime>,
        Box<dyn FnOnce() -> bool + Send>,
    ) -> Result<bool, PlatformWalletError>,
{
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.spv_arc());
    let spv = unwrap_option_or_return!(option);
    let owner = Arc::clone(&spv);
    let still_owned: Box<dyn FnOnce() -> bool + Send> = Box::new(move || !owner.owner_released());

    match run_start(spv, still_owned) {
        Ok(true) => PlatformWalletFFIResult::ok(),
        Ok(false) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            "manager was destroyed while SPV was starting",
        ),
        Err(error) => error.into(),
    }
}

#[cfg(test)]
mod spv_start_peer_tests {
    use super::*;
    use crate::handle::NULL_HANDLE;
    use std::ffi::CString;

    /// A restricted start with `peers` on no manager: the peer check runs
    /// before the handle is looked up, so a list that passes it fails with
    /// `NotFound`.
    fn restricted_start(peers: &[&str]) -> (PlatformWalletFFIResultCode, String) {
        let data_dir = CString::new("/nonexistent").expect("no NUL");
        let owned: Vec<CString> = peers
            .iter()
            .map(|peer| CString::new(*peer).expect("no NUL"))
            .collect();
        let pointers: Vec<*const c_char> = owned.iter().map(|peer| peer.as_ptr()).collect();
        let mut result = unsafe {
            platform_wallet_manager_spv_start(
                NULL_HANDLE,
                data_dir.as_ptr(),
                FFINetwork::Testnet,
                std::ptr::null(),
                pointers.as_ptr(),
                pointers.len(),
                true,
                0,
                std::ptr::null(),
                0,
                0,
            )
        };
        let code = result.code;
        let message = if result.message.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned()
        };
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        (code, message)
    }

    #[test]
    fn should_refuse_a_restricted_start_whose_peers_are_not_addresses() {
        for peers in [
            &["seed.example.org:19999"][..],
            &["192.0.2.1", "not a peer"][..],
        ] {
            let (code, message) = restricted_start(peers);
            assert_eq!(
                code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "{peers:?}"
            );
            assert!(message.contains(peers[0]), "{message}");
        }
    }

    #[test]
    fn should_let_a_restricted_start_through_with_a_usable_peer_or_no_peers() {
        // No peers at all is an offline start, not a mistake. Port 0 is an
        // address: `platform-wallet` decides about it, with a manager.
        for peers in [
            &[][..],
            &["192.0.2.1:0", "192.0.2.2:19999"][..],
            &["192.0.2.1:0"][..],
        ] {
            let (code, message) = restricted_start(peers);
            assert_eq!(
                code,
                PlatformWalletFFIResultCode::NotFound,
                "{peers:?}: {message}"
            );
        }
    }

    #[test]
    fn should_refuse_a_restricted_start_whose_peers_cannot_be_decoded() {
        let data_dir = CString::new("/nonexistent").expect("no NUL");
        // Not UTF-8, and a null entry: both are skipped while decoding, and
        // must not turn a start with peers into an offline one.
        let not_utf8: [u8; 3] = [0xff, 0xfe, 0];
        let peers = [not_utf8.as_ptr() as *const c_char, std::ptr::null()];
        let mut result = unsafe {
            platform_wallet_manager_spv_start(
                NULL_HANDLE,
                data_dir.as_ptr(),
                FFINetwork::Testnet,
                std::ptr::null(),
                peers.as_ptr(),
                peers.len(),
                true,
                0,
                std::ptr::null(),
                0,
                0,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        let message = unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert!(message.ends_with("none of the 2 given is one"), "{message}");
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    #[test]
    fn should_quote_only_a_few_short_examples_of_the_refused_peers() {
        let long = "x".repeat(10_000);
        let peers: Vec<&str> = vec![long.as_str(); 50];
        let (code, message) = restricted_start(&peers);
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert!(message.contains("none of the 50 given is one"), "{message}");
        assert_eq!(
            message.matches(&"x".repeat(MAX_PEER_EXAMPLE_CHARS)).count(),
            MAX_PEER_EXAMPLES,
            "{message}"
        );
        assert!(message.len() < 1_000, "{} bytes", message.len());
    }

    #[test]
    fn should_pass_on_every_peer_that_is_an_address() {
        // Port 0 stays in the list: which peers a client can use is not
        // decided while decoding.
        let peers = [
            "192.0.2.1:19999",
            "192.0.2.1:0",
            "seed.example.org:19999",
            "[2001:db8::1]:19999",
        ]
        .map(String::from);
        assert_eq!(
            decoded_peers(&peers),
            vec![
                "192.0.2.1:19999".parse::<SocketAddr>().expect("an address"),
                "192.0.2.1:0".parse::<SocketAddr>().expect("an address"),
                "[2001:db8::1]:19999"
                    .parse::<SocketAddr>()
                    .expect("an address"),
            ]
        );
    }
}

#[cfg(test)]
mod spv_start_registry_tests {
    use super::*;
    use crate::test_fixtures::mock_manager;
    use std::sync::mpsc;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(10);

    /// Take the code and the owned message out of a result and free it, so
    /// a result can be inspected (and sent across threads) as plain values.
    fn code_and_message(
        mut result: PlatformWalletFFIResult,
    ) -> (PlatformWalletFFIResultCode, String) {
        let code = result.code;
        let message = if result.message.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned()
        };
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        (code, message)
    }

    /// The responsiveness fix: while the native start is suspended, the
    /// registry is free, so another manager can be created (a registry
    /// write) instead of parking behind the start's store open.
    #[test]
    fn should_create_another_manager_while_a_start_is_suspended() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();

        let start_thread = std::thread::spawn(move || {
            code_and_message(start_spv_outside_registry(
                handle,
                move |_spv, still_owned| {
                    entered_tx.send(()).expect("test observes the start");
                    release_rx
                        .recv_timeout(WAIT)
                        .expect("test releases the start");
                    assert!(still_owned(), "the handle is still registered");
                    Ok(true)
                },
            ))
        });
        entered_rx
            .recv_timeout(WAIT)
            .expect("the start must reach its native step");

        // A registry write on another thread, bounded so a regression (the
        // guard held across the start again) fails instead of hanging.
        let (inserted_tx, inserted_rx) = mpsc::channel::<Handle>();
        std::thread::spawn(move || {
            let other = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
            inserted_tx.send(other).expect("test observes the insert");
        });
        let other = inserted_rx
            .recv_timeout(WAIT)
            .expect("creating another manager must not wait for the suspended start");

        release_tx.send(()).expect("start thread alive");
        let (code, message) = start_thread.join().expect("start thread panicked");
        assert_eq!(code, PlatformWalletFFIResultCode::Success, "{message}");

        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(other));
        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(handle));
    }

    /// The new lifetime boundary: a manager destroyed while its start was
    /// suspended has no owner for the started client, so the start fails
    /// with `ErrorInvalidHandle` and the client that the native start really
    /// did bring up (an offline testnet client on a scratch store, as the
    /// runtime's own tests start one) is stopped instead of being published
    /// for nobody to stop.
    #[test]
    fn should_fail_a_start_whose_manager_was_destroyed_and_stop_its_client() {
        // The store sits in a folder of its own: a manager's runtime keeps a file beside it.
        let scratch = std::env::temp_dir().join(format!(
            "spv-start-registry-{}-{}",
            std::process::id(),
            next_handle()
        ));
        let storage = scratch.join("spv");
        std::fs::create_dir_all(&storage).expect("scratch store");
        let config = ClientConfig::testnet()
            .with_storage_path(&storage)
            .with_restrict_to_configured_peers(true);

        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let spv = PLATFORM_WALLET_MANAGER_STORAGE
            .with_item(handle, |manager| manager.spv_arc())
            .expect("manager registered");

        let (code, message) =
            code_and_message(start_spv_outside_registry(handle, |spv, still_owned| {
                // The real native step, with the registry released; the owner
                // check runs under the runtime's shutdown lock, after the client
                // exists and before any run loop is published.
                let observed = Arc::clone(&spv);
                block_on_worker(async move {
                    spv.start_and_spawn(config, move || {
                        assert!(
                            observed.is_started(),
                            "the native start brought a client up"
                        );
                        // `platform_wallet_manager_destroy`'s first two steps,
                        // racing the start: the manager leaves the registry and
                        // releases its runtime.
                        let manager = PLATFORM_WALLET_MANAGER_STORAGE
                            .remove(handle)
                            .expect("the manager was registered");
                        manager.spv().release_owner();
                        still_owned()
                    })
                    .await
                })
            }));

        assert_eq!(
            code,
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            "{message}"
        );
        assert!(
            PLATFORM_WALLET_MANAGER_STORAGE
                .with_item(handle, |_| ())
                .is_none(),
            "the handle stays destroyed"
        );
        assert!(
            !spv.is_started(),
            "the orphaned client must be stopped, not published"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// The lock cycle the owner check must not form: the start holds the
    /// runtime's shutdown lock while it checks its owner; a native stop
    /// holds the registry's read guard while it waits for that lock; a
    /// registry writer queued behind the stop makes parking_lot hold every
    /// new reader back. An owner check that read the registry would wait on
    /// the writer, the writer on the stop, the stop on the start. The check
    /// reads the owner flag instead, so the start completes, the stop runs
    /// after it and the writer gets in.
    ///
    /// The scenario runs in a child process (this test binary, re-invoked on
    /// this test alone with [`REGISTRY_DEADLOCK_CHILD`] set): a regression
    /// forms a real deadlock whose threads no timeout can unwind, and in the
    /// test process they would hold the process-wide registry and wedge every
    /// other registry-backed test. The parent bounds the child and kills it
    /// instead.
    #[test]
    fn should_not_wedge_a_start_overlapping_a_native_stop_and_a_queued_registry_writer() {
        if std::env::var_os(REGISTRY_DEADLOCK_CHILD).is_some() {
            registry_deadlock_scenario();
            return;
        }

        let test_name = format!(
            "{}::should_not_wedge_a_start_overlapping_a_native_stop_and_a_queued_registry_writer",
            module_path!()
                .split_once("::")
                .map(|(_, path)| path)
                .expect("test module path below the crate root")
        );
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", &test_name, "--nocapture"])
            .env(REGISTRY_DEADLOCK_CHILD, "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn the scenario child");

        let deadline = std::time::Instant::now() + WAIT;
        let status = loop {
            if let Some(status) = child.try_wait().expect("child status") {
                break Some(status);
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let output = child.wait_with_output().expect("reap the scenario child");
        let transcript = format!(
            "--- child stdout ---\n{}\n--- child stderr ---\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        match status {
            Some(status) => assert!(
                status.success(),
                "the scenario failed in the child process ({status})\n{transcript}"
            ),
            None => {
                panic!("the scenario deadlocked: the child was killed after {WAIT:?}\n{transcript}")
            }
        }
    }

    /// Set in the child process that runs [`registry_deadlock_scenario`].
    const REGISTRY_DEADLOCK_CHILD: &str = "PLATFORM_WALLET_FFI_REGISTRY_DEADLOCK_CHILD";

    /// Each contender is established explicitly before the owner check runs:
    /// the stop signals once it holds the registry's read guard (the lock
    /// pattern of `platform_wallet_manager_spv_stop`, which keeps that guard
    /// across its blocking stop), the writer's manager is built before its
    /// insert is spawned so the thread goes straight for the write lock, and
    /// the check waits until a fresh `try_read` of the registry is refused
    /// while that known reader is still held — which, with a reader present,
    /// only a queued writer causes.
    fn registry_deadlock_scenario() {
        // The store sits in a folder of its own: a manager's runtime keeps a file beside it.
        let scratch = std::env::temp_dir().join(format!(
            "spv-start-registry-{}-{}",
            std::process::id(),
            next_handle()
        ));
        let storage = scratch.join("spv");
        std::fs::create_dir_all(&storage).expect("scratch store");
        let config = ClientConfig::testnet()
            .with_storage_path(&storage)
            .with_restrict_to_configured_peers(true);

        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        type StopThread = std::thread::JoinHandle<Option<Result<(), String>>>;
        let (threads_tx, threads_rx) =
            mpsc::channel::<(StopThread, std::thread::JoinHandle<Handle>)>();

        let (result_tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result =
                code_and_message(start_spv_outside_registry(handle, |spv, still_owned| {
                    block_on_worker(async move {
                        spv.start_and_spawn(config, move || {
                            // Under the shutdown lock. The native stop's lock
                            // pattern: the registry's read guard, held across a
                            // blocking stop that now waits for the shutdown lock.
                            let (guard_held_tx, guard_held_rx) = mpsc::channel::<()>();
                            let stop: StopThread = std::thread::spawn(move || {
                                PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
                                    let spv = manager.spv_arc();
                                    guard_held_tx.send(()).expect("test observes the guard");
                                    block_on_worker(async move { spv.stop().await })
                                        .map_err(|error| error.to_string())
                                })
                            });
                            guard_held_rx
                                .recv_timeout(WAIT)
                                .expect("the stop holds the registry's read guard");

                            // A registry writer, built first so its thread goes
                            // straight for the write lock and queues behind the
                            // stop's guard.
                            let other = mock_manager();
                            let writer = std::thread::spawn(move || {
                                PLATFORM_WALLET_MANAGER_STORAGE.insert(other)
                            });
                            let deadline = std::time::Instant::now() + WAIT;
                            while !PLATFORM_WALLET_MANAGER_STORAGE.try_read_refused() {
                                assert!(
                                    std::time::Instant::now() < deadline,
                                    "the writer never queued behind the stop's guard"
                                );
                                std::thread::sleep(Duration::from_millis(5));
                            }

                            threads_tx
                                .send((stop, writer))
                                .expect("test collects the threads");
                            still_owned()
                        })
                        .await
                    })
                }));
            result_tx.send(result).expect("test observes the start");
        });

        let (code, message) = result_rx
            .recv_timeout(WAIT)
            .expect("the start must complete: its owner check must not wait on the registry");
        assert_eq!(code, PlatformWalletFFIResultCode::Success, "{message}");

        let (stop, writer) = threads_rx.recv_timeout(WAIT).expect("the owner check ran");
        assert_eq!(
            stop.join().expect("stop thread"),
            Some(Ok(())),
            "the stop runs once the start released the shutdown lock"
        );
        let other = writer.join().expect("writer thread");

        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(other));
        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(handle));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// A start whose native step fails reports the native error as-is.
    #[test]
    fn should_report_a_failed_native_start_as_is() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());

        let (code, message) = code_and_message(start_spv_outside_registry(handle, |_spv, _| {
            Err(PlatformWalletError::SpvError("store is locked".to_string()))
        }));

        assert_ne!(code, PlatformWalletFFIResultCode::Success);
        assert!(
            message.contains("store is locked"),
            "unexpected message: {message:?}"
        );
        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(handle));
    }
}

/// Stop the SPV client.
///
/// `ErrorShutdownIncomplete`: teardown is still running; call stop again.
/// `ErrorSpvProcessRestartRequired`: restart the host process.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_spv_stop(
    handle: Handle,
) -> PlatformWalletFFIResult {
    // Under the registry guard on purpose — it mutates the manager's
    // runtime, and holding the guard makes `platform_wallet_manager_destroy`
    // wait for the stop instead of tearing the runtime down underneath it.
    // (The start cannot afford this hold: it releases the guard for its
    // multi-second store open and never re-reads the registry under the
    // runtime's shutdown lock — it reads the runtime's owner flag instead;
    // see `start_spv_outside_registry`.)
    //
    // A stop that did not complete (teardown outlived the stop deadline and
    // stays tracked for a retry, or it failed) is returned as an error: a
    // start issued after it is refused until a later stop joins the teardown.
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        let spv = manager.spv_arc();
        block_on_worker(async move { spv.stop().await })
    });
    let result = unwrap_option_or_return!(option);
    unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}

/// Arm an organic compact-filter rescan for one wallet by rewinding its
/// SPV filter-scan checkpoint (`synced_height`) to `from_height`.
///
/// This does not itself scan; it rewinds the checkpoint on the *shared*
/// wallet state the running `DashSpvClient` reads. On the filter-sync
/// loop's next tick, `dash-spv`'s `FiltersManager` observes this wallet
/// in `wallets_behind(committed_height)`, calls `reset_for_rescan()`,
/// rewinds its committed height to this wallet's `synced_height`, and
/// re-downloads / re-matches compact filters from there — matching any
/// scripts (e.g. newly watched addresses) that weren't in the watch set
/// when those blocks were first scanned.
///
/// `from_height` must be strictly below the wallet's current checkpoint.
/// Equal/forward requests are successful no-ops and never advance the
/// checkpoint.
///
/// Requires SPV running for an immediate effect; otherwise the rewound
/// checkpoint takes effect when SPV next starts and its filter loop
/// first ticks in the same process. The rewound checkpoint is in-memory
/// only (not persisted by this call); if the process dies before the rescan
/// finishes, the host must issue this request again after restart.
///
/// # Safety
/// - `wallet_id` must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_spv_rescan_filters(
    handle: Handle,
    wallet_id: *const u8,
    from_height: u32,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id);
    let wid: [u8; 32] = std::ptr::read(wallet_id as *const [u8; 32]);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.spv_rescan_filters_blocking(&wid, from_height)
    });
    let found = unwrap_option_or_return!(option);
    if !found {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::NotFound,
            "Wallet not found".to_string(),
        );
    }
    tracing::info!(
        wallet_id = %hex::encode(wid),
        from_height,
        "platform_wallet_manager_spv_rescan_filters: armed filter rescan"
    );
    PlatformWalletFFIResult::ok()
}

/// Clear all persisted SPV storage (headers, filters, state).
///
/// A running SPV client is stopped first and stays stopped; nothing is
/// cleared, and an error is returned, when that stop does not complete.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_spv_clear_storage(
    handle: Handle,
) -> PlatformWalletFFIResult {
    // Under the registry guard on purpose — it mutates the manager's
    // storage, and holding the guard makes `platform_wallet_manager_destroy`
    // wait instead of releasing the host contexts while the clear runs; see
    // `platform_wallet_manager_spv_stop`.
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        let spv = manager.spv_arc();
        block_on_worker(async move { spv.clear_storage().await })
    });
    let result = unwrap_option_or_return!(option);
    unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}
