//! Test-only fixtures shared by the crate's unit tests.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr::NonNull;
use std::sync::Arc;

use platform_wallet::changeset::PersistenceCapabilities;
use platform_wallet::PlatformWalletManager;

use crate::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use crate::event_handler::{EventExtensionCallbacks, EventHandlerCallbacks, FFIEventHandler};
use crate::persistence::{FFIPersister, PersistenceCallbacks, PersistenceExtensionCallbacks};
use crate::platform_address_p2pqkh_types::P2pqkhAddressEntryFFI;
use crate::runtime::runtime;
use crate::types::FFINetwork;
use crate::wallet_restore_types::{AccountSpecFFI, WalletRestoreEntryFFI};
use crate::xpub_render::platform_wallet_free_string;

/// A manager over a mock SDK with no-op persistence and event callbacks:
/// registrable in the handle storage, never touching the network.
pub(crate) fn mock_manager() -> PlatformWalletManager<FFIPersister> {
    mock_manager_with(noop_persister())
}

/// A persister whose changeset brackets succeed and that stores nothing.
pub(crate) fn noop_persister() -> FFIPersister {
    unsafe extern "C" fn begin(_: *mut std::ffi::c_void, _: *const u8) -> i32 {
        0
    }
    unsafe extern "C" fn end(_: *mut std::ffi::c_void, _: *const u8, _: bool) -> i32 {
        0
    }
    FFIPersister::new(PersistenceCallbacks {
        on_changeset_begin_fn: Some(begin),
        on_changeset_end_fn: Some(end),
        ..Default::default()
    })
}

/// A persister of a host that stores the wallet's `P2pqkh` platform
/// addresses: it wires and declares everything
/// `PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES` needs, takes every
/// write and holds no wallet to restore.
pub(crate) fn p2pqkh_storing_persister() -> FFIPersister {
    use std::ffi::c_void;

    unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
        0
    }
    unsafe extern "C" fn end(_: *mut c_void, _: *const u8, _: bool) -> i32 {
        0
    }
    unsafe extern "C" fn wallet_metadata(
        _: *mut c_void,
        _: *const u8,
        _: FFINetwork,
        _: *const u8,
        _: u32,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn account_registrations(
        _: *mut c_void,
        _: *const u8,
        _: *const AccountSpecFFI,
        _: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn no_wallets(
        _: *mut c_void,
        entries: *mut *const WalletRestoreEntryFFI,
        count: *mut usize,
    ) -> i32 {
        *entries = std::ptr::null();
        *count = 0;
        0
    }
    unsafe extern "C" fn free_no_wallets(
        _: *mut c_void,
        _: *const WalletRestoreEntryFFI,
        _: usize,
    ) {
    }
    unsafe extern "C" fn persist_addresses(
        _: *mut c_void,
        _: *const u8,
        _: *const P2pqkhAddressEntryFFI,
        _: usize,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn load_addresses(
        _: *mut c_void,
        _: *const u8,
        out_entries: *mut *const P2pqkhAddressEntryFFI,
        out_count: *mut usize,
    ) -> i32 {
        *out_entries = std::ptr::null();
        *out_count = 0;
        0
    }
    unsafe extern "C" fn free_addresses(_: *mut c_void, _: *const P2pqkhAddressEntryFFI, _: usize) {
    }
    FFIPersister::new_with_persistence_capabilities_and_extensions(
        PersistenceCallbacks {
            on_changeset_begin_fn: Some(begin),
            on_changeset_end_fn: Some(end),
            on_persist_wallet_metadata_fn: Some(wallet_metadata),
            on_persist_account_registrations_fn: Some(account_registrations),
            on_load_wallet_list_fn: Some(no_wallets),
            on_load_wallet_list_free_fn: Some(free_no_wallets),
            ..Default::default()
        },
        PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
            .union(PersistenceCapabilities::ATOMIC_CHANGESETS),
        PersistenceExtensionCallbacks {
            persist_p2pqkh_addresses: Some(persist_addresses),
            load_wallet_p2pqkh_addresses: Some(load_addresses),
            load_wallet_p2pqkh_addresses_free: Some(free_addresses),
            ..Default::default()
        },
    )
}

/// [`mock_manager`] over `persister`.
pub(crate) fn mock_manager_with(persister: FFIPersister) -> PlatformWalletManager<FFIPersister> {
    mock_manager_over(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("mock sdk"),
        persister,
    )
}

/// [`mock_manager_with`] over `sdk`. The manager keeps a clone of `sdk`, and
/// clones of a mock SDK share its expectations, so a test that keeps `sdk`
/// can still set the responses the manager's wallets receive.
pub(crate) fn mock_manager_over(
    sdk: dash_sdk::Sdk,
    persister: FFIPersister,
) -> PlatformWalletManager<FFIPersister> {
    let events = FFIEventHandler::new(
        EventHandlerCallbacks {
            context: std::ptr::null_mut(),
            on_wallet_event_fn: None,
            on_error_fn: None,
            on_platform_address_sync_completed_fn: None,
            on_shielded_sync_completed_fn: None,
            on_shielded_sync_progress_fn: None,
            on_shielded_tree_progress_fn: None,
            release_fn: None,
        },
        EventExtensionCallbacks::default(),
    );
    let _runtime_guard = runtime().enter();
    PlatformWalletManager::new(Arc::new(sdk), Arc::new(persister), Arc::new(events))
}

/// A host signer that signs nothing: every signature request completes
/// with an error and `can_sign_with` answers `false`. For tests whose call
/// must stop before anything is signed but still holds a real signer
/// handle. Destroy it with `rs_sdk_ffi::dash_sdk_signer_destroy`.
pub(crate) fn refusing_signer() -> *mut rs_sdk_ffi::SignerHandle {
    unsafe extern "C" fn sign(
        _signer: *const std::ffi::c_void,
        _pubkey: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
        _data: *const u8,
        _data_len: usize,
        completion_ctx: *mut std::ffi::c_void,
        completion: rs_sdk_ffi::SignCompletionCallback,
    ) {
        completion(completion_ctx, std::ptr::null(), 0, 1, std::ptr::null());
    }
    unsafe extern "C" fn can_sign(
        _signer: *const std::ffi::c_void,
        _pubkey: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
    ) -> bool {
        false
    }
    unsafe { rs_sdk_ffi::dash_sdk_signer_create(sign, can_sign, None) }
}

/// A mnemonic resolver that answers every wallet id with
/// [`TEST_PLATFORM_WALLET_MNEMONIC`](platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC).
/// Destroy it with `rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy`.
pub(crate) fn test_mnemonic_resolver() -> *mut rs_sdk_ffi::MnemonicResolverHandle {
    unsafe extern "C" fn resolve(
        _ctx: *const std::ffi::c_void,
        _wallet_id_bytes: *const u8,
        out_buf: *mut c_char,
        out_capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        let phrase = platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC.as_bytes();
        if phrase.len() + 1 > out_capacity {
            return rs_sdk_ffi::mnemonic_resolver_result::BUFFER_TOO_SMALL;
        }
        std::ptr::copy_nonoverlapping(phrase.as_ptr() as *const c_char, out_buf, phrase.len());
        *out_buf.add(phrase.len()) = 0;
        *out_len = phrase.len();
        rs_sdk_ffi::mnemonic_resolver_result::SUCCESS
    }
    unsafe {
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
            std::ptr::null_mut(),
            resolve,
            noop_resolver_destroy,
        )
    }
}

/// A mnemonic resolver that reports no mnemonic stored
/// (`mnemonic_resolver_result::NOT_FOUND`) for every wallet id. Destroy it
/// with `rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy`.
pub(crate) fn missing_mnemonic_resolver() -> *mut rs_sdk_ffi::MnemonicResolverHandle {
    unsafe extern "C" fn resolve(
        _ctx: *const std::ffi::c_void,
        _wallet_id_bytes: *const u8,
        _out_buf: *mut c_char,
        _out_capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        rs_sdk_ffi::mnemonic_resolver_result::NOT_FOUND
    }
    unsafe {
        rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
            std::ptr::null_mut(),
            resolve,
            noop_resolver_destroy,
        )
    }
}

unsafe extern "C" fn noop_resolver_destroy(_ctx: *mut std::ffi::c_void) {}

/// Runs `call` with a dangling out pointer and returns the C string it wrote,
/// or `None` for a null one, or the failure code. A failure must leave the
/// pointer null.
pub(crate) fn out_string(
    call: impl FnOnce(*mut *mut c_char) -> PlatformWalletFFIResult,
) -> Result<Option<String>, PlatformWalletFFIResultCode> {
    let mut out: *mut c_char = NonNull::dangling().as_ptr();
    let r = call(&mut out);
    if r.code != PlatformWalletFFIResultCode::Success {
        assert!(out.is_null());
        return Err(r.code);
    }
    if out.is_null() {
        return Ok(None);
    }
    let string = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_owned();
    unsafe { platform_wallet_free_string(out) };
    Ok(Some(string))
}

// Viewing-key callbacks that store nothing and load nothing: enough for a
// persister to declare `SHIELDED_VIEWING_KEYS`, which a seed-backed shielded
// bind requires.
#[cfg(feature = "shielded")]
pub(crate) unsafe extern "C" fn noop_persist_viewing_keys(
    _ctx: *mut std::ffi::c_void,
    _wallet_id: *const u8,
    _entries: *const crate::shielded_persistence::ShieldedViewingKeyFFI,
    _count: usize,
) -> i32 {
    0
}
#[cfg(feature = "shielded")]
pub(crate) unsafe extern "C" fn noop_load_viewing_keys(
    _ctx: *mut std::ffi::c_void,
    out_entries: *mut *const crate::shielded_persistence::ShieldedViewingKeyRestoreFFI,
    out_count: *mut usize,
) -> i32 {
    *out_entries = std::ptr::null();
    *out_count = 0;
    0
}
#[cfg(feature = "shielded")]
pub(crate) unsafe extern "C" fn noop_free_viewing_keys(
    _ctx: *mut std::ffi::c_void,
    _entries: *const crate::shielded_persistence::ShieldedViewingKeyRestoreFFI,
    _count: usize,
) {
}
