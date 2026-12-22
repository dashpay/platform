//! FFI callback-based implementation of PlatformEventHandler.

#[cfg(feature = "shielded")]
use crate::error::PlatformWalletFFIResultCode;
use crate::pending_operations::PendingOperationFFI;
use crate::platform_address_sync::{
    PlatformAddressSyncMetricsFFI, PlatformAddressSyncWalletResultFFI,
};
#[cfg(feature = "shielded")]
use crate::shielded_types::{
    ShieldedBalanceAccountFFI, ShieldedBalanceSourceFFI, ShieldedLocalBalanceStatusFFI,
};
use crate::shielded_types::{
    ShieldedBalanceUpdateFFI, ShieldedSyncWalletOutcomeFFI, ShieldedSyncWalletResultFFI,
};
use platform_wallet::events::{EventHandler, PlatformEventHandler, WalletEvent};
use platform_wallet::manager::dpns_sync::{DpnsSyncPassSummary, WalletDpnsSyncOutcome};
#[cfg(feature = "shielded")]
use platform_wallet::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
#[cfg(feature = "shielded")]
use platform_wallet::wallet::shielded::{
    ShieldedBalanceSource, ShieldedBalanceUpdate, ShieldedLocalBalanceState,
};
#[cfg(feature = "shielded")]
use platform_wallet::PlatformWalletError;
use platform_wallet::{PendingOperationInfo, PlatformAddressSyncSummary, WalletSyncOutcome};
use std::os::raw::{c_char, c_void};

/// Current layout version of [`EventHandlerCallbacksExtension`].
pub const PLATFORM_WALLET_EVENT_CALLBACKS_EXTENSION_VERSION: u32 = 1;

/// One wallet's owned DPNS marketplace sync result. All pointers are valid
/// only for the callback duration; managed-language bridges must copy them.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DpnsSyncWalletResultFFI {
    pub wallet_id: [u8; 32],
    pub success: bool,
    pub names_tracked: u32,
    pub names_added: u32,
    pub names_departed: u32,
    pub prices_changed: u32,
    pub error_message: *const c_char,
}

impl Default for DpnsSyncWalletResultFFI {
    fn default() -> Self {
        Self {
            wallet_id: [0; 32],
            success: false,
            names_tracked: 0,
            names_added: 0,
            names_departed: 0,
            prices_changed: 0,
            error_message: std::ptr::null(),
        }
    }
}

pub type DpnsMarketplaceSyncCompletedFn = unsafe extern "C" fn(
    context: *mut c_void,
    results: *const DpnsSyncWalletResultFFI,
    count: usize,
    sync_unix_seconds: u64,
);

pub type ShieldedBalanceChangedFn =
    unsafe extern "C" fn(context: *mut c_void, update: *const ShieldedBalanceUpdateFFI);
pub type ShieldedSyncOutcomesFn = unsafe extern "C" fn(
    context: *mut c_void,
    results: *const ShieldedSyncWalletOutcomeFFI,
    count: usize,
    sync_unix_seconds: u64,
);

pub type PlatformAddressSyncPassCompletedFn = unsafe extern "C" fn(
    context: *mut c_void,
    results: *const PlatformAddressSyncWalletResultFFI,
    count: usize,
    sync_unix_seconds: u64,
    pass_id: u64,
);
pub type PendingOperationResolvedFn =
    unsafe extern "C" fn(context: *mut c_void, operation: *const PendingOperationFFI);

/// Size/version-tagged event extension. It shares the legacy event
/// vtable's context and destructor; only callback pointers are copied.
/// This avoids growing [`EventHandlerCallbacks`] and over-reading callers
/// compiled against an older generated header.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EventHandlerCallbacksExtension {
    pub struct_size: usize,
    pub version: u32,
    pub reserved: u32,
    /// Declared inline because cbindgen does not expand a named function-
    /// pointer alias inside `Option`; using the alias here emits an opaque
    /// `Option_*` field by value and produces an invalid C header.
    pub on_dpns_marketplace_sync_completed_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            results: *const DpnsSyncWalletResultFFI,
            count: usize,
            sync_unix_seconds: u64,
        ),
    >,
    /// Called whenever a wallet's local shielded balance state changes (only
    /// emitted when the `shielded` feature is enabled in the FFI build):
    /// what `platform_wallet_manager_local_shielded_balance_snapshot` would
    /// return for the wallet now differs from the state last delivered for
    /// it, or the wallet is seen for the first time. It carries the latest
    /// state read, not every transition. `update` is valid only for the
    /// duration of the call; copy what you keep. A wallet's updates arrive in
    /// strictly increasing `revision` order. No replay: the slot is copied
    /// when the manager is created, so it receives every change from the
    /// first one on.
    ///
    /// `platform_wallet_manager_destroy` stops the emitter that calls this
    /// and waits for it within a bounded budget; when the budget runs out it
    /// returns while a delivery already in progress may still be finishing.
    /// The host context must therefore stay valid until `release_fn` runs,
    /// which happens only after that delivery has returned: the emitter holds
    /// the event handler, and with it the context, until it ends.
    ///
    /// Read only when `struct_size` covers it, so an extension built before
    /// the slot existed keeps its earlier callbacks.
    pub on_shielded_balance_changed_fn:
        Option<unsafe extern "C" fn(context: *mut c_void, update: *const ShieldedBalanceUpdateFFI)>,
    /// Called when a platform-address sync pass completes, with the pass's
    /// id. The rows are those of the legacy
    /// `EventHandlerCallbacks::on_platform_address_sync_completed_fn`, with
    /// the same lifetime: `results` and every `error_message` in it are valid
    /// only for the duration of the call, so copy what you keep. A pass over
    /// no wallets arrives as a null `results` with `count` 0.
    ///
    /// `pass_id` is the pass's id: the manager numbers its passes from 1, in
    /// the order they are admitted (the background loop's and
    /// `platform_wallet_manager_platform_address_sync_sync_now`'s alike), and
    /// never reuses a number, a reset of the sync state included.
    /// `platform_wallet_manager_platform_address_sync_sync_now_with_pass_id`
    /// returns the id of the pass it ran, so a host that resets the sync state
    /// and then runs a pass can drop every event whose `pass_id` is below that
    /// id: such an event comes from a pass that began before the reset and
    /// ended after it. `0` never arrives here, because only a pass that ran
    /// sends an event.
    ///
    /// When the host supplies this slot, Rust calls it INSTEAD of the legacy
    /// `on_platform_address_sync_completed_fn`, so a host never receives a
    /// pass twice. A host that does not supply it (a null slot, or a
    /// `struct_size` that stops before it) keeps receiving the legacy slot,
    /// without an id.
    ///
    /// Read only when `struct_size` covers it, so an extension built before
    /// the slot existed keeps its earlier callbacks.
    pub on_platform_address_sync_pass_completed_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            results: *const PlatformAddressSyncWalletResultFFI,
            count: usize,
            sync_unix_seconds: u64,
            pass_id: u64,
        ),
    >,
    /// Called once when a pending operation of a wallet is closed: its
    /// outcome became known and is written to the wallet's state, or the
    /// user gave up on it. `operation` is the row
    /// `platform_wallet_manager_pending_operations` now lists for it, valid
    /// only for the duration of the call; copy what you keep. No replay: an
    /// operation closed while no manager ran is found by listing.
    ///
    /// Runs inside the wallet call or the resume pass that closed the
    /// operation, which can hold the wallet's lifecycle gate: hand the row
    /// on and return, and do not call back into this manager from it. The
    /// host context stays valid until `release_fn` runs, as for
    /// `on_shielded_balance_changed_fn`.
    ///
    /// Read only when `struct_size` covers it, so an extension built before
    /// the slot existed keeps its earlier callbacks.
    pub on_pending_operation_resolved_fn:
        Option<unsafe extern "C" fn(context: *mut c_void, operation: *const PendingOperationFFI)>,
    /// Typed successor of `EventHandlerCallbacks::on_shielded_sync_completed_fn`:
    /// each element adds the failure's result code. When set, Rust calls it
    /// instead of the legacy slot. Fires only when the `shielded` feature is
    /// enabled in the FFI.
    ///
    /// The results array and each `error_message` pointer are valid only
    /// until this call returns. Copy any data you keep. This runs inside the
    /// sync pass, so schedule a resync after returning.
    pub on_shielded_sync_outcomes_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            results: *const ShieldedSyncWalletOutcomeFFI,
            count: usize,
            sync_unix_seconds: u64,
        ),
    >,
}

impl Default for EventHandlerCallbacksExtension {
    fn default() -> Self {
        Self {
            struct_size: std::mem::size_of::<Self>(),
            version: PLATFORM_WALLET_EVENT_CALLBACKS_EXTENSION_VERSION,
            reserved: 0,
            on_dpns_marketplace_sync_completed_fn: None,
            on_shielded_balance_changed_fn: None,
            on_platform_address_sync_pass_completed_fn: None,
            on_pending_operation_resolved_fn: None,
            on_shielded_sync_outcomes_fn: None,
        }
    }
}

/// The callbacks negotiated out of an [`EventHandlerCallbacksExtension`]:
/// each slot the host's `struct_size` and `version` prove it supplied, `None`
/// otherwise. They share the legacy vtable's context.
#[derive(Clone, Copy, Default)]
pub(crate) struct EventExtensionCallbacks {
    pub(crate) dpns_marketplace_sync_completed: Option<DpnsMarketplaceSyncCompletedFn>,
    /// Negotiated in every build so the extension layout does not depend on
    /// features; only a `shielded` build has a balance update to deliver.
    #[cfg_attr(not(feature = "shielded"), allow(dead_code))]
    pub(crate) shielded_balance_changed: Option<ShieldedBalanceChangedFn>,
    /// Replaces the legacy `on_platform_address_sync_completed_fn` when set.
    pub(crate) platform_address_sync_pass_completed: Option<PlatformAddressSyncPassCompletedFn>,
    pub(crate) pending_operation_resolved: Option<PendingOperationResolvedFn>,
    /// Replaces the legacy `on_shielded_sync_completed_fn` when set.
    #[cfg_attr(
        not(any(feature = "shielded", test)),
        expect(dead_code, reason = "shielded sync events need the `shielded` feature")
    )]
    pub(crate) shielded_sync_outcomes: Option<ShieldedSyncOutcomesFn>,
}

/// C callback vtable for event handling.
///
/// All callbacks are optional (`Option<fn>`) — pass null for events you don't
/// care about. The default behavior is to ignore the event.
///
/// # ABI growth constraint (accepted limitation)
///
/// New callback slots are appended at the **end** of this struct, which
/// preserves the byte offsets of all pre-existing fields. That keeps the
/// ABI stable for callers that read individual fields, but it does NOT make
/// by-value struct growth safe: `platform_wallet_manager_create` consumes
/// the struct via `std::ptr::read`, which copies `size_of::<Self>()` bytes
/// from the caller's pointer. A caller compiled against an older, shorter
/// copy of the generated header allocates a smaller struct, so each appended
/// slot makes `ptr::read` over-read past that allocation.
///
/// Existing slots remain frozen for compatibility. New event kinds belong
/// in the size/version-tagged [`EventHandlerCallbacksExtension`] (or a later
/// extension version), never at the end of this legacy by-value vtable.
#[repr(C)]
pub struct EventHandlerCallbacks {
    /// Opaque context pointer passed to all callbacks.
    pub context: *mut c_void,
    /// Called on wallet events (balance update, transaction received, etc.).
    /// `event_json` contains a JSON-serialized representation of the event.
    pub on_wallet_event_fn: Option<
        unsafe extern "C" fn(context: *mut c_void, event_json: *const u8, event_json_len: usize),
    >,
    /// Called on fatal errors.
    pub on_error_fn: Option<unsafe extern "C" fn(context: *mut c_void, error_msg: *const c_char)>,
    /// Called when a platform-address sync pass completes. Not called when
    /// the event extension supplies
    /// `on_platform_address_sync_pass_completed_fn`, which replaces it and
    /// also carries the pass's id.
    pub on_platform_address_sync_completed_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            results: *const PlatformAddressSyncWalletResultFFI,
            count: usize,
            sync_unix_seconds: u64,
        ),
    >,
    /// Called when a shielded sync pass completes (only emitted when
    /// the `shielded` feature is enabled in the FFI build). The
    /// callback slot is plumbed unconditionally so the C ABI is
    /// stable across feature toggles, but is only invoked when
    /// shielded support is compiled in.
    ///
    /// Runs inside the pass: copy what you keep, hand it on and return.
    pub on_shielded_sync_completed_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            results: *const ShieldedSyncWalletResultFFI,
            count: usize,
            sync_unix_seconds: u64,
        ),
    >,
    /// Called once per chunk during a shielded sync pass (~every
    /// 2048 notes processed). Carries the cumulative count of
    /// encrypted notes scanned so far in the current pass plus the
    /// latest block height observed. Lets the host render a live
    /// progress counter / ProgressView during long cold syncs.
    /// Slot is plumbed unconditionally for C-ABI stability; only
    /// fires when the `shielded` feature is enabled in the FFI.
    ///
    /// Runs inside the pass, like `on_shielded_sync_completed_fn`: hand
    /// the numbers on and return, and do not wait in it for a shielded
    /// call on this manager, for the reason given there.
    pub on_shielded_sync_progress_fn: Option<
        unsafe extern "C" fn(context: *mut c_void, cumulative_scanned: u64, block_height: u64),
    >,
    /// Called once per committed batch during a shielded sync pass as
    /// decrypted commitments are appended to the local Orchard tree.
    /// This is the "checked / committed-to-tree" signal, distinct from
    /// `on_shielded_sync_progress_fn` (which counts *downloaded*
    /// notes). `leaves_committed` is the cumulative tree leaf count;
    /// `total_target` is the on-chain MMR total leaf count, with
    /// `total_target == 0` meaning the total is **indeterminate** (the
    /// count RPC was unavailable). Pairs with the download progress
    /// callback to drive a dual ProgressView during cold syncs. Slot
    /// is plumbed unconditionally for C-ABI stability; only fires when
    /// the `shielded` feature is enabled in the FFI. Appended at the
    /// end of the struct to preserve existing field offsets.
    ///
    /// Runs inside the pass, like `on_shielded_sync_completed_fn`: hand
    /// the numbers on and return, and do not wait in it for a shielded
    /// call on this manager, for the reason given there.
    pub on_shielded_tree_progress_fn: Option<
        unsafe extern "C" fn(context: *mut c_void, leaves_committed: u64, total_target: u64),
    >,
    /// Destructor for `context`, called by Rust **exactly once** when the
    /// last internal reference to this vtable drops — that is, when the
    /// manager and every background worker that can still dispatch an
    /// event have finished. Appended at the END so the struct layout
    /// stays stable.
    ///
    /// Setting this transfers ownership of `context` to Rust: the host
    /// hands over a strong reference (Swift `Unmanaged.passRetained`, JNI
    /// a boxed `GlobalRef`) and must NOT free the context itself. The
    /// callback may fire on any thread.
    ///
    /// **Required whenever `context` is non-null** —
    /// `platform_wallet_manager_create` rejects a context-carrying vtable
    /// without a destructor, because `destroy` returns without proving
    /// every worker joined and only ownership keeps a straggler's
    /// callbacks memory-safe. A context needing no cleanup takes a no-op
    /// `release_fn`; `None` is valid only alongside a null `context`.
    pub release_fn: Option<unsafe extern "C" fn(context: *mut c_void)>,
}

// SAFETY: The context pointer is managed by the FFI caller who must ensure
// thread safety. All function pointers are inherently Send + Sync.
unsafe impl Send for EventHandlerCallbacks {}
unsafe impl Sync for EventHandlerCallbacks {}

/// Wrapper that implements `PlatformEventHandler` via FFI callbacks.
pub(crate) struct FFIEventHandler {
    callbacks: EventHandlerCallbacks,
    extension: EventExtensionCallbacks,
}

impl FFIEventHandler {
    pub(crate) fn new(
        callbacks: EventHandlerCallbacks,
        extension: EventExtensionCallbacks,
    ) -> Self {
        Self {
            callbacks,
            extension,
        }
    }
}

/// Releases the host callback context when the handler's last owner drops.
/// The handler is constructed exactly once per manager into the
/// `Arc<dyn PlatformEventHandler>` every event dispatcher clones, so this
/// `Drop` runs exactly once — after the manager and every worker that
/// could still fire an event (including a straggler that outlived a
/// non-clean shutdown) are done. See [`FFIPersister`]'s `Drop` for the
/// full ownership rationale.
///
/// [`FFIPersister`]: crate::persistence::FFIPersister
impl Drop for FFIEventHandler {
    fn drop(&mut self) {
        if let Some(release) = self.callbacks.release_fn {
            // SAFETY: `release_fn` was supplied together with `context` by
            // the host, which contracted for exactly one call on any
            // thread. This is the only call site and `Drop` runs once.
            unsafe { release(self.callbacks.context) };
        }
    }
}

// SAFETY: Same as EventHandlerCallbacks.
unsafe impl Send for FFIEventHandler {}
unsafe impl Sync for FFIEventHandler {}

impl EventHandler for FFIEventHandler {
    fn on_wallet_event(&self, event: &WalletEvent) {
        if let Some(cb) = self.callbacks.on_wallet_event_fn {
            // Use Debug formatting since WalletEvent doesn't implement Serialize.
            let debug_str = format!("{:?}", event);
            unsafe {
                cb(self.callbacks.context, debug_str.as_ptr(), debug_str.len());
            }
        }
    }

    fn on_error(&self, error: &str) {
        if let Some(cb) = self.callbacks.on_error_fn {
            if let Ok(c_str) = std::ffi::CString::new(error) {
                unsafe {
                    cb(self.callbacks.context, c_str.as_ptr());
                }
            }
        }
    }
}

impl PlatformEventHandler for FFIEventHandler {
    fn on_pending_operation_resolved(&self, operation: &PendingOperationInfo) {
        let Some(callback) = self.extension.pending_operation_resolved else {
            return;
        };
        let row = PendingOperationFFI::from(operation);
        unsafe {
            callback(self.callbacks.context, &row);
        }
    }

    fn on_dpns_marketplace_sync_completed(&self, summary: &DpnsSyncPassSummary) {
        let Some(callback) = self.extension.dpns_marketplace_sync_completed else {
            return;
        };
        if summary.wallet_results.is_empty() {
            unsafe {
                callback(
                    self.callbacks.context,
                    std::ptr::null(),
                    0,
                    summary.sync_unix_seconds,
                );
            }
            return;
        }

        let mut owned_errors = Vec::new();
        let mut results = Vec::with_capacity(summary.wallet_results.len());
        for (&wallet_id, outcome) in &summary.wallet_results {
            match outcome {
                WalletDpnsSyncOutcome::Ok(wallet_summary) => {
                    results.push(DpnsSyncWalletResultFFI {
                        wallet_id,
                        success: true,
                        names_tracked: wallet_summary.names_tracked,
                        names_added: wallet_summary.names_added.len() as u32,
                        names_departed: wallet_summary.names_departed.len() as u32,
                        prices_changed: wallet_summary.prices_changed.len() as u32,
                        error_message: std::ptr::null(),
                    });
                }
                WalletDpnsSyncOutcome::Err(error) => {
                    let error_message = std::ffi::CString::new(error.as_str()).ok();
                    let error_ptr = error_message
                        .as_ref()
                        .map_or(std::ptr::null(), |message| message.as_ptr());
                    if let Some(error_message) = error_message {
                        owned_errors.push(error_message);
                    }
                    results.push(DpnsSyncWalletResultFFI {
                        wallet_id,
                        error_message: error_ptr,
                        ..DpnsSyncWalletResultFFI::default()
                    });
                }
            }
        }
        unsafe {
            callback(
                self.callbacks.context,
                results.as_ptr(),
                results.len(),
                summary.sync_unix_seconds,
            );
        }
    }

    fn on_platform_address_sync_completed(&self, summary: &PlatformAddressSyncSummary) {
        // The extension slot, which carries the pass id, replaces the legacy
        // slot when the host supplied it, so a host never gets a pass twice.
        let pass_completed = self.extension.platform_address_sync_pass_completed;
        let legacy = self.callbacks.on_platform_address_sync_completed_fn;
        if pass_completed.is_none() && legacy.is_none() {
            return;
        }

        // Owns the error strings the rows point to, until the call returns.
        let mut owned_errors = Vec::new();
        let mut results = Vec::with_capacity(summary.wallet_results.len());
        for (&wallet_id, outcome) in &summary.wallet_results {
            match outcome {
                WalletSyncOutcome::Ok(result) => {
                    results.push(PlatformAddressSyncWalletResultFFI {
                        wallet_id,
                        success: true,
                        found_count: result.found.len(),
                        absent_count: result.absent.len(),
                        checkpoint_height: result.checkpoint_height,
                        new_sync_height: result.new_sync_height,
                        new_sync_timestamp: result.new_sync_timestamp,
                        last_known_recent_block: result.last_known_recent_block,
                        metrics: PlatformAddressSyncMetricsFFI::from(&result.metrics),
                        error_message: std::ptr::null(),
                    });
                }
                WalletSyncOutcome::Err(error) => {
                    let error_message = std::ffi::CString::new(error.as_str()).ok();
                    let error_ptr = error_message
                        .as_ref()
                        .map_or(std::ptr::null(), |message| message.as_ptr());
                    if let Some(error_message) = error_message {
                        owned_errors.push(error_message);
                    }

                    results.push(PlatformAddressSyncWalletResultFFI {
                        wallet_id,
                        success: false,
                        metrics: PlatformAddressSyncMetricsFFI::default(),
                        error_message: error_ptr,
                        ..PlatformAddressSyncWalletResultFFI::default()
                    });
                }
            }
        }
        // A pass over no wallets goes out as a null pointer with count 0, not
        // the dangling pointer of an empty `Vec`.
        let results_ptr = if results.is_empty() {
            std::ptr::null()
        } else {
            results.as_ptr()
        };

        // SAFETY: the host supplied the slot with `context`; `results` and the
        // error strings `owned_errors` holds outlive the call.
        unsafe {
            if let Some(cb) = pass_completed {
                cb(
                    self.callbacks.context,
                    results_ptr,
                    results.len(),
                    summary.sync_unix_seconds,
                    summary.pass_id,
                );
            } else if let Some(cb) = legacy {
                cb(
                    self.callbacks.context,
                    results_ptr,
                    results.len(),
                    summary.sync_unix_seconds,
                );
            }
        }
    }

    #[cfg(feature = "shielded")]
    fn on_shielded_sync_completed(&self, summary: &ShieldedSyncPassSummary) {
        let typed = self.extension.shielded_sync_outcomes;
        let legacy = self.callbacks.on_shielded_sync_completed_fn;
        if typed.is_none() && legacy.is_none() {
            return;
        }

        let mut owned_errors = Vec::new();
        let mut outcomes = Vec::with_capacity(summary.wallet_results.len());
        for (&wallet_id, outcome) in &summary.wallet_results {
            // Conversion can reject a wallet-wide sum even when each account
            // balance was valid. Report it through the existing error outcome
            // and retain its message for the entire callback invocation.
            let result = match outcome {
                WalletShieldedOutcome::Ok(result) => {
                    ShieldedSyncWalletResultFFI::ok(wallet_id, result).map_err(|e| {
                        (
                            PlatformWalletFFIResultCode::ErrorWalletOperation,
                            e.to_string(),
                        )
                    })
                }
                WalletShieldedOutcome::Skipped => {
                    Ok(ShieldedSyncWalletResultFFI::skipped(wallet_id))
                }
                WalletShieldedOutcome::Err(error) => Err((
                    PlatformWalletFFIResultCode::ErrorWalletOperation,
                    error.clone(),
                )),
                WalletShieldedOutcome::TreeInconsistent {
                    local_leaf_count,
                    chain_leaf_count,
                } => Err((
                    PlatformWalletFFIResultCode::ErrorShieldedTreeInconsistent,
                    PlatformWalletError::ShieldedTreeInconsistent {
                        local_leaf_count: *local_leaf_count,
                        chain_leaf_count: *chain_leaf_count,
                    }
                    .to_string(),
                )),
            };
            outcomes.push(match result {
                Ok(result) => ShieldedSyncWalletOutcomeFFI {
                    result,
                    error_code: PlatformWalletFFIResultCode::Success,
                },
                Err((error_code, error)) => {
                    let error_message = std::ffi::CString::new(error).ok();
                    let error_ptr = error_message
                        .as_ref()
                        .map_or(std::ptr::null(), |message| message.as_ptr());
                    if let Some(error_message) = error_message {
                        owned_errors.push(error_message);
                    }
                    ShieldedSyncWalletOutcomeFFI {
                        result: ShieldedSyncWalletResultFFI::err(wallet_id, error_ptr),
                        error_code,
                    }
                }
            });
        }

        // An empty pass is reported with a NULL array, never a dangling one.
        fn array_ptr<T>(items: &[T]) -> *const T {
            if items.is_empty() {
                std::ptr::null()
            } else {
                items.as_ptr()
            }
        }
        if let Some(cb) = typed {
            unsafe {
                cb(
                    self.callbacks.context,
                    array_ptr(&outcomes),
                    outcomes.len(),
                    summary.sync_unix_seconds,
                );
            }
        } else if let Some(cb) = legacy {
            let results: Vec<ShieldedSyncWalletResultFFI> =
                outcomes.iter().map(|outcome| outcome.result).collect();
            unsafe {
                cb(
                    self.callbacks.context,
                    array_ptr(&results),
                    results.len(),
                    summary.sync_unix_seconds,
                );
            }
        }
    }

    #[cfg(feature = "shielded")]
    fn on_shielded_sync_progress(&self, cumulative_scanned: u64, block_height: u64) {
        let Some(cb) = self.callbacks.on_shielded_sync_progress_fn else {
            return;
        };
        unsafe {
            cb(self.callbacks.context, cumulative_scanned, block_height);
        }
    }

    #[cfg(feature = "shielded")]
    fn on_shielded_tree_progress(&self, leaves_committed: u64, total_target: u64) {
        let Some(cb) = self.callbacks.on_shielded_tree_progress_fn else {
            return;
        };
        unsafe {
            cb(self.callbacks.context, leaves_committed, total_target);
        }
    }

    #[cfg(feature = "shielded")]
    fn on_shielded_balance_changed(&self, update: &ShieldedBalanceUpdate) {
        let Some(cb) = self.extension.shielded_balance_changed else {
            return;
        };
        let mut ffi = ShieldedBalanceUpdateFFI {
            wallet_id: update.wallet_id,
            revision: update.revision,
            ..ShieldedBalanceUpdateFFI::default()
        };
        // Owns the account rows `ffi.accounts` borrows for the call.
        let mut accounts: Vec<ShieldedBalanceAccountFFI> = Vec::new();
        match &update.state {
            ShieldedLocalBalanceState::Unbound => {}
            ShieldedLocalBalanceState::RestoreIncomplete => {
                ffi.status = ShieldedLocalBalanceStatusFFI::RestoreIncomplete;
            }
            ShieldedLocalBalanceState::Ready(snapshot) => {
                ffi.status = ShieldedLocalBalanceStatusFFI::Ready;
                match snapshot.ordinary_balance() {
                    Ok(balance) => {
                        ffi.ordinary_spendable_credits = balance.spendable_credits;
                        ffi.ordinary_balance_established = balance.established;
                    }
                    // Still delivered, as not established: a host showing an
                    // earlier number must learn it no longer holds.
                    Err(error) => tracing::warn!(
                        wallet_id = %hex::encode(update.wallet_id),
                        %error,
                        "shielded ordinary balance does not fit in u64; delivered as not established"
                    ),
                }
                accounts = snapshot
                    .accounts
                    .iter()
                    .map(|(account_index, balance)| ShieldedBalanceAccountFFI {
                        account_index: *account_index,
                        spendable_credits: balance.spendable_credits,
                        established: balance.is_established(),
                        last_scanned_index: balance.last_scanned_index.unwrap_or(0),
                        has_last_scanned_index: balance.last_scanned_index.is_some(),
                        source: match balance.source {
                            ShieldedBalanceSource::NoHistory => ShieldedBalanceSourceFFI::NoHistory,
                            ShieldedBalanceSource::Restored => ShieldedBalanceSourceFFI::Restored,
                            ShieldedBalanceSource::ScannedThisSession => {
                                ShieldedBalanceSourceFFI::ScannedThisSession
                            }
                        },
                    })
                    .collect();
            }
        }
        if !accounts.is_empty() {
            ffi.accounts = accounts.as_ptr();
            ffi.accounts_count = accounts.len();
        }
        // SAFETY: the host supplied `cb` with `context` for this slot; `ffi`
        // and the rows it points to outlive the call.
        unsafe {
            cb(self.callbacks.context, &ffi);
        }
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;

    /// A host compiled against an older header indexes the legacy
    /// completion array with the original element stride; every field it
    /// reads must stay where that header put it.
    #[test]
    fn should_keep_the_legacy_shielded_result_layout() {
        #[repr(C)]
        struct PublishedShieldedSyncWalletResultFFI {
            wallet_id: [u8; 32],
            success: bool,
            skipped: bool,
            cooldown_skip: bool,
            new_notes: u32,
            total_scanned: u64,
            newly_spent: u32,
            balance: u64,
            error_message: *const c_char,
        }
        type Published = PublishedShieldedSyncWalletResultFFI;
        type Current = ShieldedSyncWalletResultFFI;
        assert_eq!(
            std::mem::size_of::<Current>(),
            std::mem::size_of::<Published>()
        );
        assert_eq!(
            std::mem::align_of::<Current>(),
            std::mem::align_of::<Published>()
        );
        assert_eq!(
            std::mem::offset_of!(Current, balance),
            std::mem::offset_of!(Published, balance)
        );
        assert_eq!(
            std::mem::offset_of!(Current, error_message),
            std::mem::offset_of!(Published, error_message)
        );
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_report_wallet_balance_overflow_through_the_sync_callback() {
        use platform_wallet::wallet::shielded::ShieldedSyncSummary;
        use std::collections::BTreeMap;
        use std::ffi::CStr;

        type Received = Vec<([u8; 32], bool, u64, Option<String>)>;
        unsafe extern "C" fn capture(
            context: *mut c_void,
            results: *const ShieldedSyncWalletResultFFI,
            count: usize,
            _: u64,
        ) {
            let received = &mut *(context as *mut Received);
            for result in std::slice::from_raw_parts(results, count) {
                received.push((
                    result.wallet_id,
                    result.success,
                    result.balance,
                    (!result.error_message.is_null()).then(|| {
                        CStr::from_ptr(result.error_message)
                            .to_string_lossy()
                            .into_owned()
                    }),
                ));
            }
        }
        let mut received = Received::new();
        let handler = FFIEventHandler::new(
            EventHandlerCallbacks {
                context: &mut received as *mut Received as *mut c_void,
                on_wallet_event_fn: None,
                on_error_fn: None,
                on_platform_address_sync_completed_fn: None,
                on_shielded_sync_completed_fn: Some(capture),
                on_shielded_sync_progress_fn: None,
                on_shielded_tree_progress_fn: None,
                release_fn: None,
            },
            EventExtensionCallbacks::default(),
        );
        handler.on_shielded_sync_completed(&ShieldedSyncPassSummary {
            wallet_results: BTreeMap::from([
                (
                    [1; 32],
                    WalletShieldedOutcome::Ok(ShieldedSyncSummary {
                        balances: BTreeMap::from([(0, u64::MAX), (1, 1)]),
                        ..Default::default()
                    }),
                ),
                (
                    [2; 32],
                    WalletShieldedOutcome::Ok(ShieldedSyncSummary {
                        balances: BTreeMap::from([(0, u64::MAX - 1), (1, 1)]),
                        ..Default::default()
                    }),
                ),
                (
                    [3; 32],
                    WalletShieldedOutcome::Err("other wallet failed".to_string()),
                ),
            ]),
            sync_unix_seconds: 100,
        });
        assert_eq!(received.len(), 3);
        assert_eq!(received[0].0, [1; 32]);
        assert!(
            !received[0].1,
            "overflow must not publish a successful zero balance"
        );
        assert_eq!(received[0].2, 0);
        assert!(received[0]
            .3
            .as_ref()
            .unwrap()
            .contains("wallet-wide shielded balance exceeds u64"));
        assert_eq!(received[1], ([2; 32], true, u64::MAX, None));
        assert_eq!(
            received[2],
            ([3; 32], false, 0, Some("other wallet failed".to_string()))
        );
    }

    /// Background sync is the path hosts actually run, so an inconsistent
    /// tree must reach them as a result code, not only as message text.
    /// A host registering both slots gets each pass once, typed.
    #[cfg(feature = "shielded")]
    #[test]
    fn should_report_typed_error_codes_through_the_shielded_sync_callback() {
        use platform_wallet::wallet::shielded::ShieldedSyncSummary;
        use std::collections::BTreeMap;
        use std::ffi::CStr;

        type Received = Vec<([u8; 32], PlatformWalletFFIResultCode, Option<String>)>;
        unsafe extern "C" fn capture(
            context: *mut c_void,
            outcomes: *const ShieldedSyncWalletOutcomeFFI,
            count: usize,
            _: u64,
        ) {
            let received = &mut *(context as *mut Received);
            for outcome in std::slice::from_raw_parts(outcomes, count) {
                let result = &outcome.result;
                received.push((
                    result.wallet_id,
                    outcome.error_code,
                    (!result.error_message.is_null()).then(|| {
                        CStr::from_ptr(result.error_message)
                            .to_string_lossy()
                            .into_owned()
                    }),
                ));
            }
        }
        // Recorded so the equality below fails if the legacy slot also fires.
        unsafe extern "C" fn legacy(
            context: *mut c_void,
            _: *const ShieldedSyncWalletResultFFI,
            _: usize,
            _: u64,
        ) {
            let received = &mut *(context as *mut Received);
            received.push(([0; 32], PlatformWalletFFIResultCode::Success, None));
        }
        let mut received = Received::new();
        let handler = FFIEventHandler::new(
            EventHandlerCallbacks {
                context: &mut received as *mut Received as *mut c_void,
                on_wallet_event_fn: None,
                on_error_fn: None,
                on_platform_address_sync_completed_fn: None,
                on_shielded_sync_completed_fn: Some(legacy),
                on_shielded_sync_progress_fn: None,
                on_shielded_tree_progress_fn: None,
                release_fn: None,
            },
            EventExtensionCallbacks {
                shielded_sync_outcomes: Some(capture),
                ..EventExtensionCallbacks::default()
            },
        );
        handler.on_shielded_sync_completed(&ShieldedSyncPassSummary {
            wallet_results: BTreeMap::from([
                (
                    [1; 32],
                    WalletShieldedOutcome::Ok(ShieldedSyncSummary::default()),
                ),
                ([2; 32], WalletShieldedOutcome::Skipped),
                (
                    [3; 32],
                    WalletShieldedOutcome::Err("transport failed".to_string()),
                ),
                (
                    [4; 32],
                    WalletShieldedOutcome::TreeInconsistent {
                        local_leaf_count: 3,
                        chain_leaf_count: 2,
                    },
                ),
            ]),
            sync_unix_seconds: 100,
        });
        let inconsistent = PlatformWalletError::ShieldedTreeInconsistent {
            local_leaf_count: 3,
            chain_leaf_count: 2,
        }
        .to_string();
        assert_eq!(
            received,
            vec![
                ([1; 32], PlatformWalletFFIResultCode::Success, None),
                ([2; 32], PlatformWalletFFIResultCode::Success, None),
                (
                    [3; 32],
                    PlatformWalletFFIResultCode::ErrorWalletOperation,
                    Some("transport failed".to_string())
                ),
                (
                    [4; 32],
                    PlatformWalletFFIResultCode::ErrorShieldedTreeInconsistent,
                    Some(inconsistent)
                ),
            ]
        );
    }

    fn no_legacy_callbacks(context: *mut c_void) -> EventHandlerCallbacks {
        EventHandlerCallbacks {
            context,
            on_wallet_event_fn: None,
            on_error_fn: None,
            on_platform_address_sync_completed_fn: None,
            on_shielded_sync_completed_fn: None,
            on_shielded_sync_progress_fn: None,
            on_shielded_tree_progress_fn: None,
            release_fn: None,
        }
    }

    unsafe extern "C" fn capture_resolved_operation(
        context: *mut c_void,
        operation: *const PendingOperationFFI,
    ) {
        let received = &mut *(context as *mut Vec<PendingOperationFFI>);
        received.push(*operation);
    }

    /// The resolved operation reaches the extension callback as the row a
    /// listing would give, and a host that supplied no callback gets nothing.
    #[test]
    fn should_deliver_a_resolved_operation_to_the_extension_callback() {
        use dpp::prelude::Identifier;
        use platform_wallet::{PendingOperationKind, PendingOperationStatus};

        let operation = PendingOperationInfo {
            id: [4; 16],
            wallet_id: [1; 32],
            kind: PendingOperationKind::IdentityTopUpFromAddresses {
                identity_id: Identifier::from([6; 32]),
            },
            status: PendingOperationStatus::Landed { height: 77 },
            is_open: false,
            outcome_applied: true,
            is_stalled: false,
            can_abandon: false,
            created_at: 10,
            last_attempt_at: Some(11),
            closed_at: Some(20),
            rebroadcasts: 0,
        };
        let mut received: Vec<PendingOperationFFI> = Vec::new();
        let handler = FFIEventHandler::new(
            no_legacy_callbacks(&mut received as *mut Vec<PendingOperationFFI> as *mut c_void),
            EventExtensionCallbacks {
                pending_operation_resolved: Some(capture_resolved_operation),
                ..EventExtensionCallbacks::default()
            },
        );

        handler.on_pending_operation_resolved(&operation);
        drop(handler);

        assert_eq!(received, vec![PendingOperationFFI::from(&operation)]);
        assert_eq!(received[0].height, 77);

        let silent = FFIEventHandler::new(
            no_legacy_callbacks(std::ptr::null_mut()),
            EventExtensionCallbacks::default(),
        );
        silent.on_pending_operation_resolved(&operation);
    }

    /// What the balance callback saw, copied out during the call.
    #[cfg(feature = "shielded")]
    #[derive(Debug, PartialEq)]
    struct ReceivedBalanceUpdate {
        wallet_id: [u8; 32],
        revision: u64,
        status: ShieldedLocalBalanceStatusFFI,
        ordinary_spendable_credits: u64,
        ordinary_balance_established: bool,
        accounts: Vec<ShieldedBalanceAccountFFI>,
        accounts_null: bool,
    }

    #[cfg(feature = "shielded")]
    unsafe extern "C" fn capture_balance_update(
        context: *mut c_void,
        update: *const ShieldedBalanceUpdateFFI,
    ) {
        let received = &mut *(context as *mut Vec<ReceivedBalanceUpdate>);
        let update = &*update;
        received.push(ReceivedBalanceUpdate {
            wallet_id: update.wallet_id,
            revision: update.revision,
            status: update.status,
            ordinary_spendable_credits: update.ordinary_spendable_credits,
            ordinary_balance_established: update.ordinary_balance_established,
            accounts: if update.accounts.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(update.accounts, update.accounts_count).to_vec()
            },
            accounts_null: update.accounts.is_null(),
        });
    }

    #[cfg(feature = "shielded")]
    fn balance_handler(received: &mut Vec<ReceivedBalanceUpdate>) -> FFIEventHandler {
        FFIEventHandler::new(
            no_legacy_callbacks(received as *mut Vec<ReceivedBalanceUpdate> as *mut c_void),
            EventExtensionCallbacks {
                shielded_balance_changed: Some(capture_balance_update),
                ..EventExtensionCallbacks::default()
            },
        )
    }

    #[cfg(feature = "shielded")]
    fn account(
        spendable_credits: u64,
        source: ShieldedBalanceSource,
    ) -> platform_wallet::wallet::shielded::ShieldedLocalAccountBalance {
        platform_wallet::wallet::shielded::ShieldedLocalAccountBalance {
            spendable_credits,
            last_scanned_index: (source == ShieldedBalanceSource::ScannedThisSession).then_some(9),
            source,
        }
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_deliver_exactly_the_balance_update_to_the_extension_callback() {
        use platform_wallet::shielded_identity_account_index;
        use platform_wallet::wallet::shielded::ShieldedLocalBalanceSnapshot;
        use std::collections::BTreeMap;

        let identity_account = shielded_identity_account_index(0).expect("identity account");
        let mut received = Vec::new();
        let handler = balance_handler(&mut received);
        handler.on_shielded_balance_changed(&ShieldedBalanceUpdate {
            wallet_id: [1; 32],
            revision: 1,
            state: ShieldedLocalBalanceState::RestoreIncomplete,
        });
        handler.on_shielded_balance_changed(&ShieldedBalanceUpdate {
            wallet_id: [1; 32],
            revision: 2,
            state: ShieldedLocalBalanceState::Ready(ShieldedLocalBalanceSnapshot {
                accounts: BTreeMap::from([
                    (0, account(100, ShieldedBalanceSource::ScannedThisSession)),
                    (1, account(50, ShieldedBalanceSource::Restored)),
                    (
                        identity_account,
                        account(900, ShieldedBalanceSource::ScannedThisSession),
                    ),
                ]),
            }),
        });
        handler.on_shielded_balance_changed(&ShieldedBalanceUpdate {
            wallet_id: [2; 32],
            revision: 1,
            state: ShieldedLocalBalanceState::Ready(ShieldedLocalBalanceSnapshot {
                accounts: BTreeMap::from([(0, account(0, ShieldedBalanceSource::NoHistory))]),
            }),
        });
        handler.on_shielded_balance_changed(&ShieldedBalanceUpdate {
            wallet_id: [1; 32],
            revision: 3,
            state: ShieldedLocalBalanceState::Unbound,
        });
        drop(handler);

        assert_eq!(received.len(), 4);
        assert_eq!(
            received[0],
            ReceivedBalanceUpdate {
                wallet_id: [1; 32],
                revision: 1,
                status: ShieldedLocalBalanceStatusFFI::RestoreIncomplete,
                ordinary_spendable_credits: 0,
                ordinary_balance_established: false,
                accounts: Vec::new(),
                accounts_null: true,
            }
        );
        assert_eq!(
            received[1],
            ReceivedBalanceUpdate {
                wallet_id: [1; 32],
                revision: 2,
                status: ShieldedLocalBalanceStatusFFI::Ready,
                ordinary_spendable_credits: 150,
                ordinary_balance_established: true,
                accounts: vec![
                    ShieldedBalanceAccountFFI {
                        account_index: 0,
                        spendable_credits: 100,
                        established: true,
                        last_scanned_index: 9,
                        has_last_scanned_index: true,
                        source: ShieldedBalanceSourceFFI::ScannedThisSession,
                    },
                    ShieldedBalanceAccountFFI {
                        account_index: 1,
                        spendable_credits: 50,
                        established: true,
                        last_scanned_index: 0,
                        has_last_scanned_index: false,
                        source: ShieldedBalanceSourceFFI::Restored,
                    },
                    ShieldedBalanceAccountFFI {
                        account_index: identity_account,
                        spendable_credits: 900,
                        established: true,
                        last_scanned_index: 9,
                        has_last_scanned_index: true,
                        source: ShieldedBalanceSourceFFI::ScannedThisSession,
                    },
                ],
                accounts_null: false,
            }
        );
        assert_eq!(
            (
                received[2].status,
                received[2].ordinary_spendable_credits,
                received[2].ordinary_balance_established,
                received[2].accounts.len(),
            ),
            (ShieldedLocalBalanceStatusFFI::Ready, 0, false, 1),
            "a ledger without history is delivered with its zero not established"
        );
        assert_eq!(
            received[3],
            ReceivedBalanceUpdate {
                wallet_id: [1; 32],
                revision: 3,
                status: ShieldedLocalBalanceStatusFFI::Unbound,
                ordinary_spendable_credits: 0,
                ordinary_balance_established: false,
                accounts: Vec::new(),
                accounts_null: true,
            }
        );
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_deliver_an_ordinary_balance_past_u64_as_not_established() {
        use platform_wallet::wallet::shielded::ShieldedLocalBalanceSnapshot;
        use std::collections::BTreeMap;

        let mut received = Vec::new();
        let handler = balance_handler(&mut received);
        handler.on_shielded_balance_changed(&ShieldedBalanceUpdate {
            wallet_id: [3; 32],
            revision: 4,
            state: ShieldedLocalBalanceState::Ready(ShieldedLocalBalanceSnapshot {
                accounts: BTreeMap::from([
                    (0, account(u64::MAX, ShieldedBalanceSource::Restored)),
                    (1, account(1, ShieldedBalanceSource::Restored)),
                ]),
            }),
        });
        drop(handler);

        assert_eq!(received.len(), 1, "the update is delivered, not dropped");
        let update = &received[0];
        assert_eq!(update.revision, 4);
        assert_eq!(update.status, ShieldedLocalBalanceStatusFFI::Ready);
        assert_eq!(update.ordinary_spendable_credits, 0);
        assert!(!update.ordinary_balance_established);
        assert_eq!(update.accounts.len(), 2);
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_skip_the_balance_update_without_the_extension_slot() {
        let handler = FFIEventHandler::new(
            no_legacy_callbacks(std::ptr::null_mut()),
            EventExtensionCallbacks::default(),
        );
        // Nothing to call; must not fault on the null context.
        handler.on_shielded_balance_changed(&ShieldedBalanceUpdate {
            wallet_id: [4; 32],
            revision: 1,
            state: ShieldedLocalBalanceState::Unbound,
        });
    }

    /// What a platform-address sync callback saw, copied out during the call.
    #[derive(Debug, PartialEq)]
    struct ReceivedAddressSyncPass {
        rows: Vec<ReceivedAddressSyncRow>,
        results_null: bool,
        sync_unix_seconds: u64,
        /// `None` when the legacy slot, which carries no id, delivered it.
        pass_id: Option<u64>,
    }

    #[derive(Debug, PartialEq)]
    struct ReceivedAddressSyncRow {
        wallet_id: [u8; 32],
        success: bool,
        new_sync_height: u64,
        error_message: Option<String>,
    }

    unsafe fn copy_address_sync_pass(
        context: *mut c_void,
        results: *const PlatformAddressSyncWalletResultFFI,
        count: usize,
        sync_unix_seconds: u64,
        pass_id: Option<u64>,
    ) {
        use std::ffi::CStr;

        let rows: &[PlatformAddressSyncWalletResultFFI] = if results.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(results, count)
        };
        let received = &mut *(context as *mut Vec<ReceivedAddressSyncPass>);
        received.push(ReceivedAddressSyncPass {
            rows: rows
                .iter()
                .map(|row| ReceivedAddressSyncRow {
                    wallet_id: row.wallet_id,
                    success: row.success,
                    new_sync_height: row.new_sync_height,
                    error_message: (!row.error_message.is_null()).then(|| {
                        CStr::from_ptr(row.error_message)
                            .to_string_lossy()
                            .into_owned()
                    }),
                })
                .collect(),
            results_null: results.is_null(),
            sync_unix_seconds,
            pass_id,
        });
    }

    unsafe extern "C" fn capture_address_sync_pass(
        context: *mut c_void,
        results: *const PlatformAddressSyncWalletResultFFI,
        count: usize,
        sync_unix_seconds: u64,
        pass_id: u64,
    ) {
        copy_address_sync_pass(context, results, count, sync_unix_seconds, Some(pass_id));
    }

    unsafe extern "C" fn capture_legacy_address_sync(
        context: *mut c_void,
        results: *const PlatformAddressSyncWalletResultFFI,
        count: usize,
        sync_unix_seconds: u64,
    ) {
        copy_address_sync_pass(context, results, count, sync_unix_seconds, None);
    }

    /// A handler whose legacy and extension platform-address sync slots
    /// capture into `received`, each only when asked for.
    fn address_sync_handler(
        received: &mut Vec<ReceivedAddressSyncPass>,
        legacy: bool,
        pass_slot: bool,
    ) -> FFIEventHandler {
        FFIEventHandler::new(
            EventHandlerCallbacks {
                context: received as *mut Vec<ReceivedAddressSyncPass> as *mut c_void,
                on_wallet_event_fn: None,
                on_error_fn: None,
                on_platform_address_sync_completed_fn: legacy
                    .then_some(capture_legacy_address_sync as _),
                on_shielded_sync_completed_fn: None,
                on_shielded_sync_progress_fn: None,
                on_shielded_tree_progress_fn: None,
                release_fn: None,
            },
            EventExtensionCallbacks {
                platform_address_sync_pass_completed: pass_slot
                    .then_some(capture_address_sync_pass as _),
                ..EventExtensionCallbacks::default()
            },
        )
    }

    /// A pass over one wallet that synced and one that failed.
    fn address_sync_summary(pass_id: u64) -> PlatformAddressSyncSummary {
        use dash_sdk::platform::address_sync::AddressSyncResult;
        use std::collections::BTreeMap;

        PlatformAddressSyncSummary {
            wallet_results: BTreeMap::from([
                (
                    [1; 32],
                    WalletSyncOutcome::Ok(AddressSyncResult {
                        new_sync_height: 42,
                        ..AddressSyncResult::default()
                    }),
                ),
                (
                    [2; 32],
                    WalletSyncOutcome::Err("wallet two failed".to_string()),
                ),
            ]),
            sync_unix_seconds: 100,
            pass_id,
        }
    }

    fn expected_address_sync_rows() -> Vec<ReceivedAddressSyncRow> {
        vec![
            ReceivedAddressSyncRow {
                wallet_id: [1; 32],
                success: true,
                new_sync_height: 42,
                error_message: None,
            },
            ReceivedAddressSyncRow {
                wallet_id: [2; 32],
                success: false,
                new_sync_height: 0,
                error_message: Some("wallet two failed".to_string()),
            },
        ]
    }

    /// With both slots supplied, each pass reaches the extension slot once,
    /// with its rows, time and id, and the legacy slot is never called.
    #[test]
    fn should_deliver_the_pass_id_to_the_extension_slot_instead_of_the_legacy_slot() {
        let mut received = Vec::new();
        let handler = address_sync_handler(&mut received, true, true);
        handler.on_platform_address_sync_completed(&address_sync_summary(7));
        handler.on_platform_address_sync_completed(&PlatformAddressSyncSummary {
            sync_unix_seconds: 200,
            pass_id: 8,
            ..PlatformAddressSyncSummary::default()
        });
        drop(handler);

        assert_eq!(
            received,
            vec![
                ReceivedAddressSyncPass {
                    rows: expected_address_sync_rows(),
                    results_null: false,
                    sync_unix_seconds: 100,
                    pass_id: Some(7),
                },
                ReceivedAddressSyncPass {
                    rows: Vec::new(),
                    results_null: true,
                    sync_unix_seconds: 200,
                    pass_id: Some(8),
                },
            ]
        );
    }

    /// A host without the extension slot keeps receiving each pass through
    /// the legacy slot, without an id.
    #[test]
    fn should_deliver_the_pass_to_the_legacy_slot_without_the_extension_slot() {
        let mut received = Vec::new();
        let handler = address_sync_handler(&mut received, true, false);
        handler.on_platform_address_sync_completed(&address_sync_summary(7));
        handler.on_platform_address_sync_completed(&PlatformAddressSyncSummary {
            sync_unix_seconds: 200,
            pass_id: 8,
            ..PlatformAddressSyncSummary::default()
        });
        drop(handler);

        assert_eq!(
            received,
            vec![
                ReceivedAddressSyncPass {
                    rows: expected_address_sync_rows(),
                    results_null: false,
                    sync_unix_seconds: 100,
                    pass_id: None,
                },
                ReceivedAddressSyncPass {
                    rows: Vec::new(),
                    results_null: true,
                    sync_unix_seconds: 200,
                    pass_id: None,
                },
            ]
        );
    }

    /// Mirror of the persister-level test: the event context is released
    /// exactly once, only when the last `Arc<dyn PlatformEventHandler>`
    /// clone drops — so a straggling event dispatcher keeps the host
    /// handler alive rather than firing into freed memory.
    #[test]
    fn release_fires_once_when_the_last_arc_clone_drops() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        unsafe extern "C" fn count_release(context: *mut c_void) {
            if let Some(counter) = (context as *const AtomicUsize).as_ref() {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        }

        let releases = Box::leak(Box::new(AtomicUsize::new(0)));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(FFIEventHandler::new(
            EventHandlerCallbacks {
                context: releases as *const AtomicUsize as *mut c_void,
                on_wallet_event_fn: None,
                on_error_fn: None,
                on_platform_address_sync_completed_fn: None,
                on_shielded_sync_completed_fn: None,
                on_shielded_sync_progress_fn: None,
                on_shielded_tree_progress_fn: None,
                release_fn: Some(count_release),
            },
            EventExtensionCallbacks::default(),
        ));
        let straggler = Arc::clone(&handler);

        drop(handler);
        assert_eq!(releases.load(Ordering::SeqCst), 0);

        drop(straggler);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }
}
