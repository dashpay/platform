//! Test-only fixtures shared by the crate's unit tests.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr::NonNull;
use std::sync::Arc;

use platform_wallet::PlatformWalletManager;

use crate::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use crate::event_handler::{EventExtensionCallbacks, EventHandlerCallbacks, FFIEventHandler};
use crate::persistence::{FFIPersister, PersistenceCallbacks};
use crate::runtime::runtime;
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
