//! FFI bindings for PlatformWalletManager (wallet lifecycle management).

use crate::check_ptr;
use crate::error::*;
use crate::event_handler::{
    DpnsMarketplaceSyncCompletedFn, EventExtensionCallbacks, EventHandlerCallbacks,
    EventHandlerCallbacksExtension, FFIEventHandler, PendingOperationResolvedFn,
    PlatformAddressSyncPassCompletedFn, ShieldedBalanceChangedFn,
    PLATFORM_WALLET_EVENT_CALLBACKS_EXTENSION_VERSION,
};
use crate::handle::*;
use crate::pending_broadcast_persistence::{
    FreeWalletPendingBroadcastsFn, LoadWalletPendingBroadcastsFn,
    PersistWalletChangesetPendingBroadcastsFn,
};
use crate::pending_operation_store::{host_rows, PendingOperationStoreCallbacksFFI};
use crate::persistence::{
    FFIPersister, FreeCoreHistoryForAccountingFn, FreePrivateContactScanStateFn,
    FreePrivateContactScanStateWalletsFn, FreeTrackedMasternodesFn, FreeWalletLockedOutpointsFn,
    FreeWalletP2pqkhAddressesFn, LoadAssetLockIdentityRecipientFn, LoadAssetLockOperationIdFn,
    LoadAssetLockPlatformAddressRecipientsFn, LoadAssetLockShieldedRecipientFn,
    LoadCoreHistoryForAccountingFn, LoadIdentityBalanceBlockTimeFn, LoadPrivateContactScanStateFn,
    LoadPrivateContactScanStateWalletsFn, LoadTrackedMasternodesFn, LoadWalletLockedOutpointsFn,
    LoadWalletP2pqkhAddressesFn, PersistAssetLockIdentityRecipientFn,
    PersistAssetLockOperationIdFn, PersistAssetLockPlatformAddressRecipientsFn,
    PersistAssetLockShieldedRecipientFn, PersistChainTruncationFn, PersistCoreHistoryAccountedFn,
    PersistDpnsNameStatesFn, PersistIdentityBalanceBlockTimeFn, PersistP2pqkhAddressesFn,
    PersistPrivateContactScanStateFn, PersistTrackedMasternodesFn, PersistTransactionAccountingFn,
    PersistWalletChangesetAccountBalancesFn, PersistWalletChangesetChainLockHeightFn,
    PersistWalletChangesetInstantLocksFn, PersistWalletChangesetOutpointLocksFn,
    PersistWalletChangesetSweepsFn, PersistWalletChangesetUtxoVerdictsFn,
    PersistWalletDashPayBackfillFn, PersistenceCallbacks, PersistenceCallbacksExtension,
    PersistenceCapabilitiesFFI, PersistenceExtensionCallbacks, ResetAccountAddressPoolsFn,
    PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION,
};
use crate::runtime::{big_stack_spawn_failed, run_on_big_stack_thread, runtime};
use crate::types::{FFINetwork, Network};
use crate::{unwrap_option_or_return, unwrap_result_or_return};

use dash_context_provider::SpvSourceLease;
use dash_sdk::Sdk;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_wallet::changeset::PlatformWalletPersistence;
use platform_wallet::outbox::store::{InMemoryOutboxStore, OutboxStore};
use platform_wallet::{
    claim_spv_quorum_lease, host_outbox_store, OperationRowStore, PlatformWalletManager,
};
use platform_wallet::{PersistenceCapabilities, PERSISTENCE_CAPABILITIES_VERSION};
use std::os::raw::c_void;
use std::sync::Arc;

fn persistence_capabilities_declaration(
    value: &PersistenceCapabilitiesFFI,
) -> PersistenceCapabilities {
    if value.version == PERSISTENCE_CAPABILITIES_VERSION {
        PersistenceCapabilities::from_bits_retain(value.bits)
    } else {
        PersistenceCapabilities::NONE
    }
}

/// Create a new PlatformWalletManager.
///
/// `sdk_ptr` must point to a valid `dash_sdk::Sdk` instance — typically
/// obtained from `dash_sdk_get_inner_sdk_ptr` in `rs-sdk-ffi`, which
/// hands back a `*const c_void` pointing at the live `Sdk` field of the
/// wrapper. The FFI caller is responsible for keeping that `Sdk` alive
/// for the duration of this call. The Sdk is cloned and wrapped in Arc
/// before being stored on the manager.
///
/// We deliberately accept `*const c_void` here rather than `*const Sdk`
/// so that this header is self-contained — `Sdk` is a `dash-sdk` type
/// that cbindgen cannot expose without dragging the entire crate's
/// internal layout into the C ABI.
///
/// `persistence` and `event_handler` are callback vtables. A vtable that
/// carries a non-null `context` MUST also set `release_fn` — creation
/// fails with `ErrorInvalidParameter` otherwise. Ownership of the context
/// then transfers to Rust: the manager keeps it alive for exactly as long
/// as any internal worker can still invoke a callback, and calls
/// `release_fn` once — possibly on a background thread, possibly *after*
/// a later `destroy` returns if a worker straggles — when the last
/// reference drops. A borrowed (non-null context, null `release_fn`)
/// vtable is rejected rather than accepted-and-hoped-for, because nothing
/// but ownership can make a straggling worker safe: `destroy` returns
/// `Success` without proving quiescence, so a borrowed context would be
/// freeable by the host while a straggler can still call through it. A
/// host whose context needs no cleanup passes a no-op `release_fn`.
///
/// On a non-`Success` return Rust has NOT taken ownership of either
/// context; a host that pre-retained them must release them itself.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create(
    sdk_ptr: *const c_void,
    persistence: *const PersistenceCallbacks,
    event_handler: *const EventHandlerCallbacks,
    out_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    platform_wallet_manager_create_impl(
        sdk_ptr,
        None,
        persistence,
        event_handler,
        PersistenceCapabilities::NONE,
        PersistenceExtensionCallbacks::default(),
        EventExtensionCallbacks::default(),
        None,
        out_handle,
    )
}

/// Create a manager with an explicit, versioned persistence capability
/// declaration. This additive entry point preserves the exact layout of the
/// established [`PersistenceCallbacks`] vtable used by
/// [`platform_wallet_manager_create`]. Unknown versions fail closed to no
/// capabilities; known bits are still intersected with callback structure.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create_with_persistence_capabilities(
    sdk_ptr: *const c_void,
    persistence: *const PersistenceCallbacks,
    event_handler: *const EventHandlerCallbacks,
    persistence_capabilities: *const PersistenceCapabilitiesFFI,
    out_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(persistence_capabilities);
    let declaration = persistence_capabilities_declaration(&*persistence_capabilities);
    platform_wallet_manager_create_impl(
        sdk_ptr,
        None,
        persistence,
        event_handler,
        declaration,
        PersistenceExtensionCallbacks::default(),
        EventExtensionCallbacks::default(),
        None,
        out_handle,
    )
}

/// Create a manager with an explicit capability declaration and the current
/// size/version-tagged additive callback extension.
///
/// `persistence_extension` must point to at least its leading `struct_size`
/// field. Fields beyond that are read only when `struct_size` proves they are
/// present and the version is recognized. Unknown versions and short
/// extensions fail closed to no additive callbacks. The extension shares the
/// legacy vtable's `context` and `release_fn`; Rust copies the callback pointer
/// during this call and never retains the extension pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create_with_persistence_extensions(
    sdk_ptr: *const c_void,
    persistence: *const PersistenceCallbacks,
    event_handler: *const EventHandlerCallbacks,
    persistence_capabilities: *const PersistenceCapabilitiesFFI,
    persistence_extension: *const PersistenceCallbacksExtension,
    out_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(persistence_capabilities);
    check_ptr!(persistence_extension);
    let declaration = persistence_capabilities_declaration(&*persistence_capabilities);
    let extensions = persistence_extension_callbacks(persistence_extension);
    platform_wallet_manager_create_impl(
        sdk_ptr,
        None,
        persistence,
        event_handler,
        declaration,
        extensions,
        EventExtensionCallbacks::default(),
        None,
        out_handle,
    )
}

/// Create a manager with both size/version-tagged persistence and event
/// extensions. Additive event callbacks share the legacy event vtable's
/// context and release function; Rust copies supported slots and never
/// retains either extension pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create_with_extensions(
    sdk_ptr: *const c_void,
    persistence: *const PersistenceCallbacks,
    event_handler: *const EventHandlerCallbacks,
    persistence_capabilities: *const PersistenceCapabilitiesFFI,
    persistence_extension: *const PersistenceCallbacksExtension,
    event_extension: *const EventHandlerCallbacksExtension,
    out_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(persistence_capabilities);
    check_ptr!(persistence_extension);
    check_ptr!(event_extension);
    let declaration = persistence_capabilities_declaration(&*persistence_capabilities);
    let persistence_extensions = persistence_extension_callbacks(persistence_extension);
    let event_extensions = event_extension_callbacks(event_extension);
    platform_wallet_manager_create_impl(
        sdk_ptr,
        None,
        persistence,
        event_handler,
        declaration,
        persistence_extensions,
        event_extensions,
        None,
        out_handle,
    )
}

/// Create a manager from an owning SDK handle, with the persistence and event
/// extensions of [`platform_wallet_manager_create_with_extensions`].
///
/// When the SDK's current context provider takes quorum keys from an SPV
/// client, as the providers `dash_sdk_create_spv` and
/// `dash_sdk_create_adaptive` build do, the manager serves them from its own
/// SPV client for as long as the manager lives. Only one manager can serve an
/// SDK; a second one fails here.
///
/// The SDK handle is borrowed only for this synchronous call. The manager
/// retains an `Sdk` clone, never the raw handle. Context ownership follows
/// [`platform_wallet_manager_create`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create_with_sdk(
    sdk_handle: *mut rs_sdk_ffi::SDKHandle,
    persistence: *const PersistenceCallbacks,
    event_handler: *const EventHandlerCallbacks,
    persistence_capabilities: *const PersistenceCapabilitiesFFI,
    persistence_extension: *const PersistenceCallbacksExtension,
    event_extension: *const EventHandlerCallbacksExtension,
    out_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    create_with_sdk(
        sdk_handle,
        persistence,
        event_handler,
        persistence_capabilities,
        persistence_extension,
        event_extension,
        None,
        out_handle,
    )
}

/// The version of [`PlatformWalletManagerOptionsFFI`] this build reads.
pub const PLATFORM_WALLET_MANAGER_OPTIONS_VERSION: u32 = 1;

/// Size/version-tagged options of a manager, for
/// [`platform_wallet_manager_create_with_sdk_and_options`]. Later options are
/// appended at the end and read only when `struct_size` covers them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PlatformWalletManagerOptionsFFI {
    pub struct_size: usize,
    pub version: u32,
    pub reserved: u32,
    /// The host's storage of pending operations, so that an operation sent
    /// with an unknown outcome is still known after a restart. Null keeps
    /// them in memory, by the host's choice: a restart then forgets them.
    ///
    /// Rust copies the table during the call; its `context` must stay valid
    /// until Rust calls the table's `release_fn`, which can be after the
    /// manager is destroyed, and one live manager uses a host's
    /// rows at a time. A callback that fails refuses what needed it with
    /// `ErrorPendingOperationStore`: a new request is not sent, and for an
    /// operation sent earlier it decides nothing. The manager never falls
    /// back to memory.
    pub pending_operation_store: *const PendingOperationStoreCallbacksFFI,
}

impl Default for PlatformWalletManagerOptionsFFI {
    fn default() -> Self {
        Self {
            struct_size: std::mem::size_of::<Self>(),
            version: PLATFORM_WALLET_MANAGER_OPTIONS_VERSION,
            reserved: 0,
            pending_operation_store: std::ptr::null(),
        }
    }
}

/// [`platform_wallet_manager_create_with_sdk`], with the options of
/// [`PlatformWalletManagerOptionsFFI`].
///
/// `options` must point to at least its leading `struct_size` field. Unlike
/// a callback extension, options are never dropped silently: an unknown
/// `version`, a `struct_size` that does not cover the store, or a store
/// table this build cannot use in full is refused with
/// `ErrorInvalidParameter`, because a manager that ignored the host's store
/// would keep pending operations in memory without the host knowing. On a
/// non-`Success` return Rust has NOT taken ownership of the persistence or
/// event callback contexts. The store's context is different: Rust owns it
/// from the moment it reads a complete store table, and releases it through
/// `release_fn` exactly once, also when this call then fails, so the host
/// must not release it again ([`PendingOperationStoreCallbacksFFI`]).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_create_with_sdk_and_options(
    sdk_handle: *mut rs_sdk_ffi::SDKHandle,
    persistence: *const PersistenceCallbacks,
    event_handler: *const EventHandlerCallbacks,
    persistence_capabilities: *const PersistenceCapabilitiesFFI,
    persistence_extension: *const PersistenceCallbacksExtension,
    event_extension: *const EventHandlerCallbacksExtension,
    options: *const PlatformWalletManagerOptionsFFI,
    out_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(options);
    let pending_operations = unwrap_result_or_return!(pending_operation_rows(options));
    create_with_sdk(
        sdk_handle,
        persistence,
        event_handler,
        persistence_capabilities,
        persistence_extension,
        event_extension,
        pending_operations,
        out_handle,
    )
}

/// The host's pending operation rows `options` names, `None` for a null
/// table.
///
/// # Safety
/// `options` must point to a live struct whose `struct_size` honestly
/// describes its allocation, and its table, when covered and not null, must
/// point to a live table whose `struct_size` does the same.
unsafe fn pending_operation_rows(
    options: *const PlatformWalletManagerOptionsFFI,
) -> Result<Option<Arc<dyn OperationRowStore>>, PlatformWalletFFIResult> {
    let refused = |reason: String| {
        PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorInvalidParameter, reason)
    };
    let supplied_size = std::ptr::addr_of!((*options).struct_size).read();
    let version_end =
        std::mem::offset_of!(PlatformWalletManagerOptionsFFI, version) + std::mem::size_of::<u32>();
    let store_end = std::mem::offset_of!(PlatformWalletManagerOptionsFFI, pending_operation_store)
        + std::mem::size_of::<*const PendingOperationStoreCallbacksFFI>();
    if supplied_size < version_end
        || std::ptr::addr_of!((*options).version).read() != PLATFORM_WALLET_MANAGER_OPTIONS_VERSION
    {
        return Err(refused(format!(
            "manager options are not version {PLATFORM_WALLET_MANAGER_OPTIONS_VERSION}; no \
             manager was created"
        )));
    }
    if supplied_size < store_end {
        return Err(refused(
            "manager options do not cover pending_operation_store; no manager was created"
                .to_string(),
        ));
    }
    let store = std::ptr::addr_of!((*options).pending_operation_store).read();
    if store.is_null() {
        return Ok(None);
    }
    host_rows(store).map(Some)
}

/// The body of the constructors that take an owning SDK handle.
#[allow(clippy::too_many_arguments)]
unsafe fn create_with_sdk(
    sdk_handle: *mut rs_sdk_ffi::SDKHandle,
    persistence: *const PersistenceCallbacks,
    event_handler: *const EventHandlerCallbacks,
    persistence_capabilities: *const PersistenceCapabilitiesFFI,
    persistence_extension: *const PersistenceCallbacksExtension,
    event_extension: *const EventHandlerCallbacksExtension,
    pending_operations: Option<Arc<dyn OperationRowStore>>,
    out_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(sdk_handle);
    check_ptr!(persistence_capabilities);
    check_ptr!(persistence_extension);
    check_ptr!(event_extension);

    let sdk_ptr = rs_sdk_ffi::dash_sdk_get_inner_sdk_ptr(sdk_handle);
    if sdk_ptr.is_null() {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "SDK has no inner SDK".to_string(),
        );
    }
    // Claimed before the manager exists, so a refusal never takes ownership
    // of the host's callback contexts.
    let spv_quorum_lease =
        unwrap_result_or_return!(claim_spv_quorum_lease(&*(sdk_ptr as *const Sdk)));

    let declaration = persistence_capabilities_declaration(&*persistence_capabilities);
    let persistence_extensions = persistence_extension_callbacks(persistence_extension);
    let event_extensions = event_extension_callbacks(event_extension);
    platform_wallet_manager_create_impl(
        sdk_ptr,
        spv_quorum_lease,
        persistence,
        event_handler,
        declaration,
        persistence_extensions,
        event_extensions,
        pending_operations,
        out_handle,
    )
}

/// The persistence capabilities a manager created from these callbacks
/// would attest, without creating one: the declaration intersected with what
/// the vtable and the extension structurally carry, as
/// [`platform_wallet_manager_create_with_extensions`] computes them. For a
/// host adapter's own tests, such as the JNI layer checking which bridge
/// overrides keep a capability. `persistence` is consumed: its `release_fn`
/// runs before this returns.
///
/// # Safety
/// As for [`platform_wallet_manager_create_with_extensions`]: `extension`
/// must point to a readable [`PersistenceCallbacksExtension`] of at least
/// its declared `struct_size`, and `persistence`'s context must be valid
/// for its `release_fn`.
pub unsafe fn effective_persistence_capabilities(
    persistence: PersistenceCallbacks,
    declared: &PersistenceCapabilitiesFFI,
    extension: *const PersistenceCallbacksExtension,
) -> PersistenceCapabilities {
    host_persister(persistence, declared, extension).persistence_capabilities()
}

/// The persister a manager created from these callbacks would write through.
///
/// # Safety
/// As for [`effective_persistence_capabilities`].
pub(crate) unsafe fn host_persister(
    persistence: PersistenceCallbacks,
    declared: &PersistenceCapabilitiesFFI,
    extension: *const PersistenceCallbacksExtension,
) -> FFIPersister {
    FFIPersister::new_with_persistence_capabilities_and_extensions(
        persistence,
        persistence_capabilities_declaration(declared),
        persistence_extension_callbacks(extension),
    )
}

/// Read one negotiated slot out of a size/version-tagged extension struct
/// — the single authority for the gate every reader below applies. A slot
/// is read only when the host's declared `struct_size` proves it was
/// allocated, so an extension built before the slot existed keeps its
/// earlier callbacks and simply never has the new one read — the
/// fail-closed half of the negotiation a bare-pointer callback struct
/// cannot perform itself (dashpay/platform#4406, finding 2). The version
/// check stays an exact match on purpose: the version names the field
/// ordering, and appending under it is what `struct_size` exists for.
///
/// # Safety
/// `$extension` must point to a live extension struct of type `$ext_ty`
/// whose `struct_size` honestly describes its allocation.
macro_rules! negotiated_extension_slot {
    ($extension:expr, $ext_ty:ty, $supplied_size:expr, $version_ok:expr, $field:ident, $fn_ty:ty) => {{
        let extension: *const $ext_ty = $extension;
        // Width from the TYPE, deliberately — not `size_of_val` of the
        // field. Taking `&(*extension).$field` would form a reference into
        // memory the host may not have allocated (a field past `struct_size`
        // is the very case this gate exists for), and a reference to invalid
        // memory is undefined behaviour even when it is never read.
        //
        // The type still cannot silently disagree with the field: the read
        // below binds to `Option<$fn_ty>`, so a mismatched `$fn_ty` fails to
        // COMPILE rather than sizing the gate against the wrong width —
        // refusing a slot the host allocated, or accepting a read past its
        // allocation. Before the gate passes nothing but `offset_of!` and
        // `size_of` arithmetic happens; the host allocation is not touched.
        let callback_end =
            std::mem::offset_of!($ext_ty, $field) + std::mem::size_of::<Option<$fn_ty>>();
        if !$version_ok || $supplied_size < callback_end {
            None
        } else {
            let slot: Option<$fn_ty> = std::ptr::addr_of!((*extension).$field).read();
            slot
        }
    }};
}

/// Read every negotiated persistence-extension slot through
/// [`negotiated_extension_slot!`] — one gate authority, applied per slot,
/// so a host whose `struct_size` stops mid-struct keeps exactly the
/// earlier slots it allocated.
unsafe fn persistence_extension_callbacks(
    extension: *const PersistenceCallbacksExtension,
) -> PersistenceExtensionCallbacks {
    // ONE snapshot of the header for the whole negotiation. Reading
    // `struct_size` and `version` per slot would let a host that mutates its
    // extension while `create` runs — or one whose struct lives in shared or
    // mapped memory — have slot 1 negotiated against one declared layout and
    // slot 6 against another, producing a callback set that never
    // corresponded to any single declaration the host made.
    let supplied_size = std::ptr::addr_of!((*extension).struct_size).read();
    let version_end =
        std::mem::offset_of!(PersistenceCallbacksExtension, version) + std::mem::size_of::<u32>();
    let version_ok = supplied_size >= version_end
        && std::ptr::addr_of!((*extension).version).read()
            == PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION;

    macro_rules! slot {
        ($field:ident, $fn_ty:ty) => {
            negotiated_extension_slot!(
                extension,
                PersistenceCallbacksExtension,
                supplied_size,
                version_ok,
                $field,
                $fn_ty
            )
        };
    }

    PersistenceExtensionCallbacks {
        dpns_name_states: slot!(on_persist_dpns_name_states_fn, PersistDpnsNameStatesFn),
        persist_tracked_masternodes: slot!(
            on_persist_tracked_masternodes_fn,
            PersistTrackedMasternodesFn
        ),
        load_tracked_masternodes: slot!(on_load_tracked_masternodes_fn, LoadTrackedMasternodesFn),
        load_tracked_masternodes_free: slot!(
            on_load_tracked_masternodes_free_fn,
            FreeTrackedMasternodesFn
        ),
        wallet_changeset_sweeps: slot!(
            on_persist_wallet_changeset_sweeps_fn,
            PersistWalletChangesetSweepsFn
        ),
        wallet_changeset_chain_lock_height: slot!(
            on_persist_wallet_changeset_chain_lock_height_fn,
            PersistWalletChangesetChainLockHeightFn
        ),
        wallet_changeset_utxo_verdicts: slot!(
            on_persist_wallet_changeset_utxo_verdicts_fn,
            PersistWalletChangesetUtxoVerdictsFn
        ),
        persist_identity_balance_block_time: slot!(
            on_persist_identity_balance_block_time_fn,
            PersistIdentityBalanceBlockTimeFn
        ),
        load_identity_balance_block_time: slot!(
            on_load_identity_balance_block_time_fn,
            LoadIdentityBalanceBlockTimeFn
        ),
        wallet_dashpay_backfill: slot!(
            on_persist_wallet_dashpay_backfill_fn,
            PersistWalletDashPayBackfillFn
        ),
        persist_asset_lock_operation_id: slot!(
            on_persist_asset_lock_operation_id_fn,
            PersistAssetLockOperationIdFn
        ),
        load_asset_lock_operation_id: slot!(
            on_load_asset_lock_operation_id_fn,
            LoadAssetLockOperationIdFn
        ),
        persist_asset_lock_shielded_recipient: slot!(
            on_persist_asset_lock_shielded_recipient_fn,
            PersistAssetLockShieldedRecipientFn
        ),
        load_asset_lock_shielded_recipient: slot!(
            on_load_asset_lock_shielded_recipient_fn,
            LoadAssetLockShieldedRecipientFn
        ),
        persist_private_contact_scan_state: slot!(
            on_persist_private_contact_scan_state_fn,
            PersistPrivateContactScanStateFn
        ),
        load_private_contact_scan_state: slot!(
            on_load_private_contact_scan_state_fn,
            LoadPrivateContactScanStateFn
        ),
        load_private_contact_scan_state_free: slot!(
            on_load_private_contact_scan_state_free_fn,
            FreePrivateContactScanStateFn
        ),
        load_private_contact_scan_state_wallets: slot!(
            on_load_private_contact_scan_state_wallets_fn,
            LoadPrivateContactScanStateWalletsFn
        ),
        load_private_contact_scan_state_wallets_free: slot!(
            on_load_private_contact_scan_state_wallets_free_fn,
            FreePrivateContactScanStateWalletsFn
        ),
        wallet_changeset_outpoint_locks: slot!(
            on_persist_wallet_changeset_outpoint_locks_fn,
            PersistWalletChangesetOutpointLocksFn
        ),
        load_wallet_locked_outpoints: slot!(
            on_load_wallet_locked_outpoints_fn,
            LoadWalletLockedOutpointsFn
        ),
        load_wallet_locked_outpoints_free: slot!(
            on_load_wallet_locked_outpoints_free_fn,
            FreeWalletLockedOutpointsFn
        ),
        reset_account_address_pools: slot!(
            on_reset_account_address_pools_fn,
            ResetAccountAddressPoolsFn
        ),
        persist_p2pqkh_addresses: slot!(on_persist_p2pqkh_addresses_fn, PersistP2pqkhAddressesFn),
        load_wallet_p2pqkh_addresses: slot!(
            on_load_wallet_p2pqkh_addresses_fn,
            LoadWalletP2pqkhAddressesFn
        ),
        load_wallet_p2pqkh_addresses_free: slot!(
            on_load_wallet_p2pqkh_addresses_free_fn,
            FreeWalletP2pqkhAddressesFn
        ),
        persist_asset_lock_identity_recipient: slot!(
            on_persist_asset_lock_identity_recipient_fn,
            PersistAssetLockIdentityRecipientFn
        ),
        load_asset_lock_identity_recipient: slot!(
            on_load_asset_lock_identity_recipient_fn,
            LoadAssetLockIdentityRecipientFn
        ),
        wallet_changeset_account_balances: slot!(
            on_persist_wallet_changeset_account_balances_fn,
            PersistWalletChangesetAccountBalancesFn
        ),
        persist_transaction_accounting: slot!(
            on_persist_transaction_accounting_fn,
            PersistTransactionAccountingFn
        ),
        load_core_history_for_accounting: slot!(
            on_load_core_history_for_accounting_fn,
            LoadCoreHistoryForAccountingFn
        ),
        load_core_history_for_accounting_free: slot!(
            on_load_core_history_for_accounting_free_fn,
            FreeCoreHistoryForAccountingFn
        ),
        persist_core_history_accounted: slot!(
            on_persist_core_history_accounted_fn,
            PersistCoreHistoryAccountedFn
        ),
        persist_asset_lock_platform_address_recipients: slot!(
            on_persist_asset_lock_platform_address_recipients_fn,
            PersistAssetLockPlatformAddressRecipientsFn
        ),
        load_asset_lock_platform_address_recipients: slot!(
            on_load_asset_lock_platform_address_recipients_fn,
            LoadAssetLockPlatformAddressRecipientsFn
        ),
        persist_chain_truncation: slot!(on_persist_chain_truncation_fn, PersistChainTruncationFn),
        wallet_changeset_instant_locks: slot!(
            on_persist_wallet_changeset_instant_locks_fn,
            PersistWalletChangesetInstantLocksFn
        ),
        wallet_changeset_pending_broadcasts: slot!(
            on_persist_wallet_changeset_pending_broadcasts_fn,
            PersistWalletChangesetPendingBroadcastsFn
        ),
        load_wallet_pending_broadcasts: slot!(
            on_load_wallet_pending_broadcasts_fn,
            LoadWalletPendingBroadcastsFn
        ),
        load_wallet_pending_broadcasts_free: slot!(
            on_load_wallet_pending_broadcasts_free_fn,
            FreeWalletPendingBroadcastsFn
        ),
    }
}

/// Read every negotiated event-extension slot through
/// [`negotiated_extension_slot!`], against one snapshot of the header (see
/// [`persistence_extension_callbacks`]): a host whose `struct_size` stops
/// before a slot keeps exactly the earlier slots it allocated.
unsafe fn event_extension_callbacks(
    extension: *const EventHandlerCallbacksExtension,
) -> EventExtensionCallbacks {
    let supplied_size = std::ptr::addr_of!((*extension).struct_size).read();
    let version_end =
        std::mem::offset_of!(EventHandlerCallbacksExtension, version) + std::mem::size_of::<u32>();
    let version_ok = supplied_size >= version_end
        && std::ptr::addr_of!((*extension).version).read()
            == PLATFORM_WALLET_EVENT_CALLBACKS_EXTENSION_VERSION;

    macro_rules! slot {
        ($field:ident, $fn_ty:ty) => {
            negotiated_extension_slot!(
                extension,
                EventHandlerCallbacksExtension,
                supplied_size,
                version_ok,
                $field,
                $fn_ty
            )
        };
    }

    EventExtensionCallbacks {
        dpns_marketplace_sync_completed: slot!(
            on_dpns_marketplace_sync_completed_fn,
            DpnsMarketplaceSyncCompletedFn
        ),
        shielded_balance_changed: slot!(on_shielded_balance_changed_fn, ShieldedBalanceChangedFn),
        platform_address_sync_pass_completed: slot!(
            on_platform_address_sync_pass_completed_fn,
            PlatformAddressSyncPassCompletedFn
        ),
        pending_operation_resolved: slot!(
            on_pending_operation_resolved_fn,
            PendingOperationResolvedFn
        ),
    }
}

// The C entry point's own shape: every callback table and out-param the
// hosts pass, threaded straight through. Splitting it would only move the
// same arguments behind a struct the FFI cannot express.
#[allow(clippy::too_many_arguments)]
unsafe fn platform_wallet_manager_create_impl(
    sdk_ptr: *const c_void,
    spv_quorum_lease: Option<SpvSourceLease>,
    persistence: *const PersistenceCallbacks,
    event_handler: *const EventHandlerCallbacks,
    declared_capabilities: PersistenceCapabilities,
    persistence_extensions: PersistenceExtensionCallbacks,
    event_extensions: EventExtensionCallbacks,
    pending_operations: Option<Arc<dyn OperationRowStore>>,
    out_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(sdk_ptr);
    check_ptr!(persistence);
    check_ptr!(event_handler);
    check_ptr!(out_handle);

    // Ownership is mandatory for a context-carrying vtable: `destroy`
    // returns `Success` without proving every worker joined, which is only
    // sound because a straggler's `Arc` keeps the host context alive via
    // `release_fn`. A borrowed context (non-null, no destructor) would
    // reintroduce the freed-context callback exactly on the non-clean
    // path, so it is rejected up front instead of accepted unsafely.
    if !(*persistence).context.is_null() && (*persistence).release_fn.is_none() {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "persistence callbacks carry a context but no release_fn; the manager owns \
             callback contexts (released when its last worker drops) and cannot accept \
             a borrowed context — pass a release_fn (a no-op one if the context needs \
             no cleanup)"
                .to_string(),
        );
    }
    if !(*event_handler).context.is_null() && (*event_handler).release_fn.is_none() {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "event-handler callbacks carry a context but no release_fn; the manager owns \
             callback contexts (released when its last worker drops) and cannot accept \
             a borrowed context — pass a release_fn (a no-op one if the context needs \
             no cleanup)"
                .to_string(),
        );
    }

    let sdk = Arc::new((*(sdk_ptr as *const Sdk)).clone());
    let persister = Arc::new(
        FFIPersister::new_with_persistence_capabilities_and_extensions(
            std::ptr::read(persistence),
            declared_capabilities,
            persistence_extensions,
        ),
    );
    let handler: Arc<dyn platform_wallet::PlatformEventHandler> = Arc::new(FFIEventHandler::new(
        std::ptr::read(event_handler),
        event_extensions,
    ));

    // `PlatformWalletManager::new` spawns the wallet-event adapter
    // task on construction (the subscriber that translates upstream
    // `WalletEvent`s into `PlatformWalletChangeSet`s). `tokio::spawn`
    // panics if no runtime is in scope, which is the default state on
    // the FFI thread — Swift calls us synchronously, no reactor
    // attached. Enter the FFI's shared runtime for the duration of
    // the constructor so the spawn lands on it; the guard drops on
    // return and leaves the spawned task running on that runtime.
    let _runtime_guard = runtime().enter();

    let pending_operations: Arc<dyn OutboxStore> = match pending_operations {
        Some(rows) => host_outbox_store(rows),
        None => Arc::new(InMemoryOutboxStore::new()),
    };
    let manager = PlatformWalletManager::with_pending_operation_store(
        sdk,
        persister,
        handler,
        pending_operations,
    );
    if let Some(lease) = spv_quorum_lease {
        manager.serve_spv_quorums(lease);
    }
    let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(manager);
    *out_handle = handle;

    PlatformWalletFFIResult::ok()
}

/// Query the versioned persistence capabilities of a live manager.
///
/// The returned mask is derived from the callback vtable copied at manager
/// creation. Callers must check `version` before interpreting known bits and
/// ignore unknown bits for forward compatibility.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_persistence_capabilities(
    manager_handle: Handle,
    out_capabilities: *mut PersistenceCapabilitiesFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_capabilities);

    let capabilities = PLATFORM_WALLET_MANAGER_STORAGE
        .with_item(manager_handle, |manager| manager.persistence_capabilities());
    let capabilities = unwrap_option_or_return!(capabilities);
    *out_capabilities = capabilities.into();
    PlatformWalletFFIResult::ok()
}

/// Whether the manager has frozen its durable sync watermark this session
/// (dashpay/platform#4069).
///
/// `true` means a persistence `store()` was rejected — the one remaining
/// fault trigger; the lossless persistence channel cannot drop or lag
/// events — so the affected wallet's persisted
/// `syncedHeight` is deliberately held behind the chain tip and a rescan is
/// pending on the next launch. Hosts poll this to surface a hard
/// "verification failed / rescan pending" state instead of the fault being
/// visible only in error logs.
///
/// The flag latches: once `true` it stays `true` for this manager
/// instance's lifetime (a destroyed-and-recreated manager starts unlatched).
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_sync_fault_detected(
    handle: Handle,
    out_detected: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_detected);

    let option =
        PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.sync_fault_detected());
    *out_detected = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// End the asset-lock waits of this manager's wallets that have no deadline, now and from here
/// on: see `PlatformWalletManager::end_asset_lock_waits_without_deadline`.
///
/// For a host that is closing the manager. [`platform_wallet_manager_destroy`] does the same, but
/// a host waits for its running calls before it destroys, and a funding call parked on a ChainLock
/// that never comes would keep it waiting for good. Call this after the host stopped admitting
/// calls and before it waits for the running ones. It cannot be undone for this manager.
///
/// Ending a wait writes nothing and releases nothing: the lock stays tracked, and the next
/// manager finishes it. How the call that was waiting fails is that call's own, so read its
/// `payment_delivery`, not its code:
///
/// - `LockHeld` with the lock in `held_asset_lock`: resume that lock with the next manager.
/// - `MaybeSent` with no lock named, when the call had already submitted to Platform with an
///   InstantSend proof before it waited: find the lock in the tracked list before resuming.
/// - The code is the one the same export gives for a finality timeout: `ErrorWalletOperation`
///   from the funding exports that fold their errors, and `ErrorUnknown` from those that pass
///   the wallet error's own code (the wallet drain and the CoinJoin drain).
///
/// Waits that have a deadline run to it.
///
/// Takes the registry shared, as a read does, so it runs beside the manager's running calls. It
/// can still wait behind a registry writer that is queued, such as a manager being created or
/// destroyed.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_end_asset_lock_waits_without_deadline(
    handle: Handle,
) -> PlatformWalletFFIResult {
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.end_asset_lock_waits_without_deadline()
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Map the C `has_x: bool` + `x` companion-pair idiom to a Rust `Option<u32>`.
///
/// `has == true` yields `Some(value)` — including `Some(0)`, kept distinct
/// from `has == false` which yields `None`. Mirrors the crate's `has_config`
/// optional-scalar convention; there is no `u32::MAX` sentinel.
fn birth_height_override_opt(has: bool, value: u32) -> Option<u32> {
    if has {
        Some(value)
    } else {
        None
    }
}

/// Shared body for the seed-based wallet-creation exports.
///
/// `birth_height_override` is threaded verbatim into
/// `create_wallet_from_seed_bytes`; the no-override export passes `None`.
#[allow(clippy::too_many_arguments)]
unsafe fn create_wallet_from_seed_impl(
    manager_handle: Handle,
    network: FFINetwork,
    seed_bytes: *const u8,
    seed_len: usize,
    account_options: u32,
    birth_height_override: Option<u32>,
    out_wallet_handle: *mut Handle,
    out_wallet_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    check_ptr!(seed_bytes);
    check_ptr!(out_wallet_handle);
    check_ptr!(out_wallet_id);
    if seed_len != 64 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("Seed must be 64 bytes, got {seed_len}"),
        );
    }

    let network: Network = network.into();

    // Zeroize the FFI-boundary copy of the master secret on drop. Passed by
    // reference so the manager method doesn't take an un-zeroized owned copy.
    let mut seed = zeroize::Zeroizing::new([0u8; 64]);
    std::ptr::copy_nonoverlapping(seed_bytes, seed.as_mut_ptr(), 64);

    let accounts = match account_options {
        0 => WalletAccountCreationOptions::None,
        1 => WalletAccountCreationOptions::Default,
        _ => WalletAccountCreationOptions::Default,
    };

    // Polled on the big-stack thread, not the caller's: in an unoptimized
    // build, registration and the private payment restore it runs need
    // several hundred KiB of stack, more than a small host thread has left
    // (dashpay/platform#6020). `run_on_big_stack_thread` rather than
    // `block_on_worker` because the future borrows the manager and the seed.
    let spawned = run_on_big_stack_thread(|| {
        PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
            runtime().block_on(manager.create_wallet_from_seed_bytes(
                network,
                &seed,
                accounts,
                birth_height_override,
            ))
        })
    });
    let option = match spawned {
        Ok(option) => option,
        Err(e) => return big_stack_spawn_failed("wallet create", e),
    };
    let result = unwrap_option_or_return!(option);
    let wallet = unwrap_result_or_return!(result);
    let wallet_id = wallet.wallet_id();
    let wallet_handle = PLATFORM_WALLET_STORAGE.insert(wallet);
    *out_wallet_handle = wallet_handle;
    *out_wallet_id = wallet_id;
    PlatformWalletFFIResult::ok()
}

/// Shared body for the mnemonic-based wallet-creation exports.
///
/// `passphrase` is the wallet's BIP-39 passphrase, null for none; the exports
/// without one pass null. `birth_height_override` is threaded verbatim into
/// `create_wallet_from_mnemonic`; the no-override export passes `None`.
#[allow(clippy::too_many_arguments)]
unsafe fn create_wallet_from_mnemonic_impl(
    manager_handle: Handle,
    mnemonic: *const std::os::raw::c_char,
    passphrase: *const std::os::raw::c_char,
    network: FFINetwork,
    account_options: u32,
    birth_height_override: Option<u32>,
    out_wallet_handle: *mut Handle,
    out_wallet_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    check_ptr!(mnemonic);
    check_ptr!(out_wallet_handle);
    check_ptr!(out_wallet_id);

    let mnemonic_str = unwrap_result_or_return!(std::ffi::CStr::from_ptr(mnemonic).to_str());
    // Borrowed from the caller's buffer: the passphrase is never copied here.
    // The wallet signs through a mnemonic resolver, so a passphrase no
    // resolver could return is refused: the wallet could never derive a key
    // again.
    let passphrase_str = unwrap_result_or_return!(resolver_passphrase_from_c_str(passphrase));

    let network: Network = network.into();

    let accounts = match account_options {
        0 => WalletAccountCreationOptions::None,
        _ => WalletAccountCreationOptions::Default,
    };

    // Big-stack polling for the same reason as the seed create above.
    let spawned = run_on_big_stack_thread(|| {
        PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
            runtime().block_on(manager.create_wallet_from_mnemonic(
                mnemonic_str,
                passphrase_str,
                network,
                accounts,
                birth_height_override,
            ))
        })
    });
    let option = match spawned {
        Ok(option) => option,
        Err(e) => return big_stack_spawn_failed("wallet create", e),
    };
    let result = unwrap_option_or_return!(option);
    let wallet = unwrap_result_or_return!(result);
    let wallet_id = wallet.wallet_id();
    let wallet_handle = PLATFORM_WALLET_STORAGE.insert(wallet);
    *out_wallet_handle = wallet_handle;
    *out_wallet_id = wallet_id;
    PlatformWalletFFIResult::ok()
}

/// Create a wallet from raw seed bytes (64 bytes).
///
/// On success, `out_wallet_handle` is set to a `PlatformWallet` handle and
/// `out_wallet_id` is filled with the 32-byte wallet ID.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create_wallet_from_seed(
    manager_handle: Handle,
    network: FFINetwork,
    seed_bytes: *const u8,
    seed_len: usize,
    account_options: u32,
    out_wallet_handle: *mut Handle,
    out_wallet_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    create_wallet_from_seed_impl(
        manager_handle,
        network,
        seed_bytes,
        seed_len,
        account_options,
        None,
        out_wallet_handle,
        out_wallet_id,
    )
}

/// Create a wallet from raw seed bytes (64 bytes) with an optional
/// birth-height override.
///
/// Identical to [`platform_wallet_manager_create_wallet_from_seed`] but lets
/// the caller pin the wallet's birth height. `has_birth_height_override ==
/// false` behaves exactly like the no-override export (`None`);
/// `has_birth_height_override == true` passes `Some(birth_height_override)`,
/// including `Some(0)`.
///
/// On success, `out_wallet_handle` is set to a `PlatformWallet` handle and
/// `out_wallet_id` is filled with the 32-byte wallet ID.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create_wallet_from_seed_with_birth_height(
    manager_handle: Handle,
    network: FFINetwork,
    seed_bytes: *const u8,
    seed_len: usize,
    account_options: u32,
    has_birth_height_override: bool,
    birth_height_override: u32,
    out_wallet_handle: *mut Handle,
    out_wallet_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    create_wallet_from_seed_impl(
        manager_handle,
        network,
        seed_bytes,
        seed_len,
        account_options,
        birth_height_override_opt(has_birth_height_override, birth_height_override),
        out_wallet_handle,
        out_wallet_id,
    )
}

/// Create a wallet from a BIP39 mnemonic phrase (English).
///
/// On success, `out_wallet_handle` is set to a `PlatformWallet` handle and
/// `out_wallet_id` is filled with the 32-byte wallet ID.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create_wallet_from_mnemonic(
    manager_handle: Handle,
    mnemonic: *const std::os::raw::c_char,
    network: FFINetwork,
    account_options: u32,
    out_wallet_handle: *mut Handle,
    out_wallet_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    create_wallet_from_mnemonic_impl(
        manager_handle,
        mnemonic,
        std::ptr::null(),
        network,
        account_options,
        None,
        out_wallet_handle,
        out_wallet_id,
    )
}

/// Create a wallet from a BIP39 mnemonic phrase (English) with an optional
/// birth-height override.
///
/// Identical to [`platform_wallet_manager_create_wallet_from_mnemonic`] but
/// lets the caller pin the wallet's birth height. `has_birth_height_override
/// == false` behaves exactly like the no-override export (`None`);
/// `has_birth_height_override == true` passes `Some(birth_height_override)`,
/// including `Some(0)`.
///
/// On success, `out_wallet_handle` is set to a `PlatformWallet` handle and
/// `out_wallet_id` is filled with the 32-byte wallet ID.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_create_wallet_from_mnemonic_with_birth_height(
    manager_handle: Handle,
    mnemonic: *const std::os::raw::c_char,
    network: FFINetwork,
    account_options: u32,
    has_birth_height_override: bool,
    birth_height_override: u32,
    out_wallet_handle: *mut Handle,
    out_wallet_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    create_wallet_from_mnemonic_impl(
        manager_handle,
        mnemonic,
        std::ptr::null(),
        network,
        account_options,
        birth_height_override_opt(has_birth_height_override, birth_height_override),
        out_wallet_handle,
        out_wallet_id,
    )
}

/// Create a wallet from a BIP39 mnemonic phrase and an optional BIP-39
/// passphrase (the "25th word"), with an optional birth-height override.
///
/// `passphrase` is a NUL-terminated UTF-8 string, taken as the user typed it
/// (BIP-39's NFKD normalization is applied while deriving). Null or empty
/// creates the wallet
/// [`platform_wallet_manager_create_wallet_from_mnemonic_with_birth_height`]
/// creates, with the same wallet id. Any other value creates a different
/// wallet with a different id. The passphrase is not stored: the host keeps it
/// and returns it from the passphrase callback of the mnemonic resolver it
/// builds with `dash_sdk_mnemonic_resolver_create_with_passphrase`, or the
/// wallet cannot sign.
///
/// A passphrase of `PASSPHRASE_RESOLVER_BUFFER_CAPACITY` bytes or more is
/// refused with `ErrorInvalidParameter`: no resolver could return it.
///
/// `has_birth_height_override` and `birth_height_override` are as in
/// [`platform_wallet_manager_create_wallet_from_mnemonic_with_birth_height`].
///
/// On success, `out_wallet_handle` is set to a `PlatformWallet` handle and
/// `out_wallet_id` is filled with the 32-byte wallet ID.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_create_wallet_from_mnemonic_with_passphrase(
    manager_handle: Handle,
    mnemonic: *const std::os::raw::c_char,
    passphrase: *const std::os::raw::c_char,
    network: FFINetwork,
    account_options: u32,
    has_birth_height_override: bool,
    birth_height_override: u32,
    out_wallet_handle: *mut Handle,
    out_wallet_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    create_wallet_from_mnemonic_impl(
        manager_handle,
        mnemonic,
        passphrase,
        network,
        account_options,
        birth_height_override_opt(has_birth_height_override, birth_height_override),
        out_wallet_handle,
        out_wallet_id,
    )
}

/// Hydrate the manager from its persister.
///
/// Triggers `on_load_wallet_list_fn` on the persistence callbacks to
/// fetch the persisted wallet list from the client side (SwiftData),
/// reconstructs each wallet as **watch-only** via its stored root +
/// per-account xpubs, and registers them inside the manager. Does not
/// produce wallet handles — the caller should follow up with
/// [`platform_wallet_manager_get_wallet`] per `wallet_id` it knows
/// about.
///
/// On error the handle stays valid and the manager is unchanged: fix the
/// store and call again, or destroy the manager and reconstruct it. Reopening
/// the same store path requires all persister references to be released.
/// [`platform_wallet_manager_destroy`] drops the manager's own references;
/// wallet handles, workers and in-flight operations can retain others after
/// it returns.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_load_from_persistor(
    manager_handle: Handle,
) -> PlatformWalletFFIResult {
    // Big-stack polling, as for the creates above: the load registers every
    // stored wallet and, with a shielded store configured, restores their
    // private payments.
    let spawned = run_on_big_stack_thread(|| {
        PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
            runtime().block_on(manager.load_from_persistor())
        })
    });
    let option = match spawned {
        Ok(option) => option,
        Err(e) => return big_stack_spawn_failed("persistor load", e),
    };
    let result = unwrap_option_or_return!(option);
    unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}

/// Get a `PlatformWallet` handle for a wallet registered in the
/// manager. Returns `NotFound` if no wallet with the given
/// id is currently held.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_get_wallet(
    manager_handle: Handle,
    wallet_id: *const [u8; 32],
    out_wallet_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id);
    check_ptr!(out_wallet_handle);
    let wallet_id_value = *wallet_id;

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
        runtime().block_on(manager.get_wallet(&wallet_id_value))
    });
    let inner = unwrap_option_or_return!(option);
    match inner {
        Some(wallet) => {
            let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
            *out_wallet_handle = handle;
            PlatformWalletFFIResult::ok()
        }
        None => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::NotFound,
            format!(
                "Wallet {} not found in manager",
                hex::encode(wallet_id_value)
            ),
        ),
    }
}

/// Destroy a PlatformWalletManager handle.
///
/// Runs the full lifecycle shutdown (quiesce + join every coordinator,
/// SPV, the payment-hook tasks, and the event adapter) and removes the
/// handle. Shutdown waits are bounded except for SPV's waits for a
/// concurrent start/stop and in-flight client queries. Always returns
/// `Success` for a live handle.
///
/// A non-clean shutdown — a worker that outlived its join budget — is
/// logged, **not** surfaced as an error, because it is no longer a
/// safety problem the host could act on: a straggling worker holds a
/// strong reference to the callback vtables, and creation guarantees
/// every context-carrying vtable is owned (`release_fn` required), so
/// the host objects stay alive until that worker exits, at which point
/// Rust releases them. Nothing dangles, nothing needs a retry, nothing
/// needs a deliberate leak on the host side.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_destroy(
    handle: Handle,
) -> PlatformWalletFFIResult {
    if let Some(manager) = PLATFORM_WALLET_MANAGER_STORAGE.remove(handle) {
        // Before the teardown's SPV stop: an SPV start that is still
        // constructing its client checks this under the runtime's shutdown
        // lock and, finding its owner gone, stops that client instead of
        // publishing a run loop nothing could stop (see
        // `platform_wallet_manager_spv_start`).
        manager.spv().release_owner();
        // Run the full lifecycle shutdown to completion, not just the
        // platform-address sync. `shutdown()` is idempotent, so this is
        // safe even if the host already stopped some sync managers
        // before calling destroy.
        let report = runtime().block_on(manager.shutdown());
        if !report.all_clean() {
            // A worker panicked, exceeded its join budget, or stayed
            // detached. Its persister/event-handler Arcs keep the host
            // callback contexts alive until it actually exits, so this
            // is diagnostic, not a UAF hazard.
            tracing::warn!(
                ?report,
                "platform wallet manager shutdown did not join every worker \
                 cleanly; stragglers keep their callback contexts alive and \
                 release them on exit"
            );
        }
        // Host contexts release with their last reference, which may outlive
        // this manager through a wallet handle, worker or in-flight operation.
    }
    PlatformWalletFFIResult::ok()
}

/// Remove one wallet from the manager, tearing down its generation's deferred
/// state in the same linearization step.
///
/// Generic over the persister so tests can drive the exact production sequence
/// with the in-crate test fixture (the FFI handle storage is pinned to
/// [`FFIPersister`](crate::persistence::FFIPersister)). The ordering here is the
/// invariant under test — see the `remove_wallet_lifecycle_tests` module.
pub(crate) async fn remove_wallet_and_tear_down_generation<
    P: platform_wallet::changeset::PlatformWalletPersistence + 'static,
>(
    manager: &platform_wallet::PlatformWalletManager<P>,
    wallet_id: &[u8; 32],
) -> Result<(), platform_wallet::PlatformWalletError> {
    // The removal and the sweep below are ONE linearization point, taken under
    // the REMOVED GENERATION'S OWN lifecycle gate. `remove_wallet_with_teardown`
    // owns that gate, so the ordering cannot be got wrong here — or by any other
    // caller, including a direct Rust embedder that never goes through this FFI.
    //
    // What the single step buys (`dashpay/platform#4185`): the removal's own
    // `.await`s (shielded-coordinator and identity-sync unregistration) used to
    // sit in a gap between the removal and the sweep, and a concurrent
    // `core_wallet_signed_payment_broadcast` on a retained handle slipped through
    // it — its entry was still registered, `is_same_generation` passes (a removed
    // generation matches itself), the age guard is skipped (`last_processed_height`
    // is `None` once the wallet is gone, which the guard maps to "not expired"),
    // and it reached the broadcaster, pushing a removed wallet's payment onto the
    // network.
    //
    // Acquiring the gate waits for this generation's payment operations that have
    // entered their liveness-check/publish section. It does NOT wait for one still
    // awaiting an external signer: those take the gate only after the signature
    // returns (see `core_wallet_signed_payment_finalize` and
    // `core_wallet_tx_builder_finalize`), deliberately, so an open signing prompt
    // cannot stall teardown. Such a late finalizer instead observes the removed
    // generation at its own liveness check and abandons rather than publishing.
    manager
        .remove_wallet_with_teardown(wallet_id, |removed| {
            // The wallet and its accounts' `ReservationSet`s are now gone from
            // the manager, so the deferred-payment reservations cease to exist —
            // there is nothing to reconcile. DROP (do not release) this
            // generation's registry tokens and its finalized-tx handles. This
            // is the teardown half of the single generation policy both deferred
            // paths share: it makes any stale handle to the removed generation
            // inert, so a later destroy/release of a lingering handle can never
            // release-by-outpoint against a re-created generation's inputs.
            let core = removed.core();
            crate::core_wallet::signed_payment::SIGNED_PAYMENT_REGISTRY
                .remove_entries_for_wallet(core);
            crate::handle::CORE_SIGNED_TRANSACTION_STORAGE
                .remove_matching(|tx| tx.wallet.is_same_generation(core));
            crate::handle::PREPARED_DASHPAY_PAYMENT_STORAGE.remove_matching(|prepared| {
                prepared.payment.core_wallet().is_same_generation(core)
            });
        })
        .await?;
    Ok(())
}

/// Restart sync for a wallet: its Core filters from the wallet's birth height, its Platform address
/// balances with a full scan, and the shielded pools from their first note.
///
/// Deletes nothing, so the host must not delete any row either: saved positions are rewound
/// through the persistence callbacks, and the scans correct the data held as they read it again.
/// The shielded pools are scanned once per network, so that scan restarts for the network's other
/// wallets too. Starts no sync loop. Safe to call again after an error.
///
/// # Safety
/// - `wallet_id` must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_resync_wallet(
    handle: Handle,
    wallet_id: *const u8,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id);
    let wallet_id = std::ptr::read(wallet_id as *const [u8; 32]);
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.resync_wallet(&wallet_id))
    });
    let result = unwrap_option_or_return!(option);
    unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}

/// Remove one wallet from the manager. Idempotent on missing wallets.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_remove_wallet(
    manager_handle: Handle,
    wallet_id: *const [u8; 32],
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id);
    let wallet_id_value = *wallet_id;

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
        runtime().block_on(remove_wallet_and_tear_down_generation(
            manager,
            &wallet_id_value,
        ))
    });
    let result = unwrap_option_or_return!(option);
    match result {
        Ok(()) => PlatformWalletFFIResult::ok(),
        // Idempotency: a wallet that's already gone is the success
        // state callers want. Everything else is a real failure.
        Err(platform_wallet::PlatformWalletError::WalletNotFound(_)) => {
            PlatformWalletFFIResult::ok()
        }
        Err(e) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!(
                "Failed to remove wallet {}: {}",
                hex::encode(wallet_id_value),
                e
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain_fork::{ChainForkPlannerFFI, ChainTruncationFFI};
    use crate::contact_persistence::{
        ContactRequestRemovalFFI, PrivateContactRequestsPositionFFI, PrivateShieldedAddressFFI,
    };
    use crate::pending_broadcast_persistence::PendingBroadcastFFI;
    use crate::pending_operation_store::test_host::TestHost;
    use crate::pending_operations::{
        platform_wallet_manager_abandon_pending_operation,
        platform_wallet_manager_pending_operation_store_status,
        platform_wallet_manager_pending_operations, platform_wallet_pending_operations_free,
        PendingOperationStoreStatusFFI,
    };
    use crate::platform_address_p2pqkh_types::P2pqkhAddressEntryFFI;
    use crate::platform_address_sync::PlatformAddressSyncWalletResultFFI;
    use dash_context_provider::{
        ContextProvider, ContextProviderError, ContractSource, SpvContextProvider,
    };
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::{DataContract, Identifier};
    use dpp::version::PlatformVersion;
    use std::ffi::{CStr, CString};
    use std::sync::atomic::{AtomicUsize, Ordering};

    unsafe extern "C" fn begin_changeset(_context: *mut c_void, _wallet_id: *const u8) -> i32 {
        0
    }

    unsafe extern "C" fn end_changeset(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _success: bool,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn persist_dpns_name_states(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _rows: *const crate::dpns_name_state_persistence::DpnsNameStateFFI,
        _rows_count: usize,
        _removed_ptr: *const crate::dpns_name_state_persistence::DpnsNameStateKeyFFI,
        _removed_count: usize,
    ) -> i32 {
        0
    }

    /// Exact allocation shape used by a host compiled before the tracked
    /// callback trio was appended to `PersistenceCallbacksExtension`.
    #[repr(C)]
    struct DpnsOnlyPersistenceCallbacksExtension {
        struct_size: usize,
        version: u32,
        reserved: u32,
        on_persist_dpns_name_states_fn: Option<PersistDpnsNameStatesFn>,
    }

    unsafe extern "C" fn persist_wallet_changeset_sweeps(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _sweeps: *const crate::core_wallet_types::SweepBatchFFI,
        _sweeps_count: usize,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn persist_wallet_changeset_chain_lock_height(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _chain_lock_height: u32,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn persist_wallet_changeset_utxo_verdicts(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _verdicts: *const crate::core_wallet_types::UtxoCreditVerdictFFI,
        _verdicts_count: usize,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn persist_wallet_dashpay_backfill(
        _context: *mut c_void,
        _wallet_id: *const u8,
        _floor: u32,
        _rewound_from: u32,
        _covered: *const crate::core_wallet_types::DashPayBackfillCoveredContactFFI,
        _covered_count: usize,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn persist_tracked_masternodes(
        _context: *mut c_void,
        _network: *const std::os::raw::c_char,
        _rows: *const crate::persistence::TrackedMasternodeFFI,
        _rows_count: usize,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn load_tracked_masternodes(
        _context: *mut c_void,
        _network: *const std::os::raw::c_char,
        _out_rows: *mut *const crate::persistence::TrackedMasternodeFFI,
        _out_count: *mut usize,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn load_tracked_masternodes_free(
        _context: *mut c_void,
        _rows: *const crate::persistence::TrackedMasternodeFFI,
        _count: usize,
    ) {
    }

    fn persistence_callbacks() -> PersistenceCallbacks {
        PersistenceCallbacks {
            on_changeset_begin_fn: Some(begin_changeset),
            on_changeset_end_fn: Some(end_changeset),
            ..Default::default()
        }
    }

    fn assert_legacy_persistence_callbacks_layout() {
        #[cfg(not(feature = "shielded"))]
        assert_eq!(
            std::mem::size_of::<PersistenceCallbacks>(),
            25 * std::mem::size_of::<usize>()
        );
        #[cfg(feature = "shielded")]
        assert_eq!(
            std::mem::size_of::<PersistenceCallbacks>(),
            41 * std::mem::size_of::<usize>()
        );
    }

    fn event_callbacks() -> EventHandlerCallbacks {
        EventHandlerCallbacks {
            context: std::ptr::null_mut(),
            on_wallet_event_fn: None,
            on_error_fn: None,
            on_platform_address_sync_completed_fn: None,
            on_shielded_sync_completed_fn: None,
            on_shielded_sync_progress_fn: None,
            on_shielded_tree_progress_fn: None,
            release_fn: None,
        }
    }

    /// Counts invocations through a `*mut AtomicUsize` context — stands in
    /// for the host's release trampoline.
    unsafe extern "C" fn counting_release(context: *mut c_void) {
        if let Some(counter) = (context as *const std::sync::atomic::AtomicUsize).as_ref() {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// A context-carrying vtable without a `release_fn` must be rejected
    /// at creation. `destroy` returns `Success` without proving every
    /// worker joined; that is only sound because a straggler's `Arc`
    /// keeps the host context alive via ownership. Accepting a borrowed
    /// context would let a legacy caller free it after a "successful"
    /// destroy while a straggler can still call through it — the exact
    /// use-after-free this FFI exists to prevent.
    #[test]
    fn create_rejects_context_carrying_vtable_without_release_fn() {
        let sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let sentinel = 0xC0FFEEusize as *mut c_void;

        // Persistence vtable with a context but no destructor.
        let mut callbacks = persistence_callbacks();
        callbacks.context = sentinel;
        let event_cbs = event_callbacks();
        let mut handle = 0;
        let result = unsafe {
            platform_wallet_manager_create(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_cbs,
                &mut handle,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "borrowed persistence context must be rejected"
        );

        // Event vtable with a context but no destructor.
        let callbacks = persistence_callbacks();
        let mut event_cbs = event_callbacks();
        event_cbs.context = sentinel;
        let result = unsafe {
            platform_wallet_manager_create(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_cbs,
                &mut handle,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "borrowed event context must be rejected"
        );

        // Null contexts stay valid without a destructor (the
        // `configure(modelContainer: nil)` shape).
        let callbacks = persistence_callbacks();
        let event_cbs = event_callbacks();
        let result = unsafe {
            platform_wallet_manager_create(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_cbs,
                &mut handle,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    }

    /// The owned-context contract end to end through the public FFI: when
    /// both vtables set `release_fn`, destroying the manager releases each
    /// context exactly once — after shutdown has joined every worker, so
    /// the release IS the proof that nothing can call back into the host
    /// anymore. This is the contract that lets Swift `passRetained` /
    /// JNI box-transfer their callback objects instead of leaking them
    /// whenever teardown is not provably clean.
    #[test]
    fn destroy_releases_owned_callback_contexts_exactly_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let persistence_releases = AtomicUsize::new(0);
        let event_releases = AtomicUsize::new(0);

        let sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let mut callbacks = persistence_callbacks();
        callbacks.context = &persistence_releases as *const AtomicUsize as *mut c_void;
        callbacks.release_fn = Some(counting_release);
        let mut event_cbs = event_callbacks();
        event_cbs.context = &event_releases as *const AtomicUsize as *mut c_void;
        event_cbs.release_fn = Some(counting_release);

        let mut handle = 0;
        let result = unsafe {
            platform_wallet_manager_create(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_cbs,
                &mut handle,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            persistence_releases.load(Ordering::SeqCst),
            0,
            "context must stay alive while the manager lives"
        );
        assert_eq!(event_releases.load(Ordering::SeqCst), 0);

        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);

        assert_eq!(
            persistence_releases.load(Ordering::SeqCst),
            1,
            "destroy must release the persistence context exactly once"
        );
        assert_eq!(
            event_releases.load(Ordering::SeqCst),
            1,
            "destroy must release the event context exactly once"
        );

        // Destroying a stale handle must not double-release.
        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(persistence_releases.load(Ordering::SeqCst), 1);
        assert_eq!(event_releases.load(Ordering::SeqCst), 1);
    }

    /// An SDK handle `create` builds for regtest, on loopback addresses no
    /// test waits on: a strict SPV SDK only parses them.
    fn regtest_sdk_handle(
        create: unsafe extern "C" fn(*const rs_sdk_ffi::DashSDKConfig) -> rs_sdk_ffi::DashSDKResult,
    ) -> *mut rs_sdk_ffi::SDKHandle {
        let loopback = CString::new("http://127.0.0.1:1").expect("address");
        let config = rs_sdk_ffi::DashSDKConfig {
            network: rs_sdk_ffi::FFINetwork::Regtest,
            dapi_addresses: loopback.as_ptr(),
            skip_asset_lock_proof_verification: false,
            request_retry_count: 1,
            request_timeout_ms: 1_000,
            quorum_url: loopback.as_ptr(),
            platform_version: 0,
        };
        let result = unsafe { create(&config) };
        assert!(result.error.is_null(), "the SDK must build offline");
        result.data as *mut rs_sdk_ffi::SDKHandle
    }

    /// `platform_wallet_manager_create_with_sdk` with no capabilities or
    /// extensions declared, returning the result's code and message.
    fn create_with_sdk(
        sdk: *mut rs_sdk_ffi::SDKHandle,
        persistence: &PersistenceCallbacks,
        events: &EventHandlerCallbacks,
        out_handle: *mut Handle,
    ) -> (PlatformWalletFFIResultCode, String) {
        let capabilities = PersistenceCapabilitiesFFI {
            version: PERSISTENCE_CAPABILITIES_VERSION,
            reserved: 0,
            bits: 0,
        };
        let persistence_extension = PersistenceCallbacksExtension::default();
        let event_extension = EventHandlerCallbacksExtension::default();
        let mut result = unsafe {
            platform_wallet_manager_create_with_sdk(
                sdk,
                persistence,
                events,
                &capabilities,
                &persistence_extension,
                &event_extension,
                out_handle,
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

    /// No contracts, for a strict SPV provider whose contracts no test reads.
    struct NoContracts;

    impl ContractSource for NoContracts {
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

        fn register_data_contract(&self, _contract: Arc<DataContract>) {}
    }

    /// The manager serves the SPV slot of its SDK's current provider. Native
    /// code can replace the provider an FFI-built SDK started with; a manager
    /// serving the replaced provider's slot would serve keys nobody reads,
    /// while the current provider's lookups fail closed.
    #[test]
    fn should_claim_the_slot_of_a_provider_set_after_build() {
        let sdk_handle = regtest_sdk_handle(rs_sdk_ffi::dash_sdk_create_spv);
        let sdk = unsafe { &*(rs_sdk_ffi::dash_sdk_get_inner_sdk_ptr(sdk_handle) as *const Sdk) };
        let replacement = SpvContextProvider::new(Arc::new(NoContracts), sdk.network);
        let slot = replacement.spv_source_slot().expect("an SPV slot");
        sdk.set_context_provider(replacement)
            .expect("a provider for the SDK's network");

        let mut handle = 0;
        let (code, message) = create_with_sdk(
            sdk_handle,
            &persistence_callbacks(),
            &event_callbacks(),
            &mut handle,
        );
        assert_eq!(code, PlatformWalletFFIResultCode::Success, "{message}");
        assert!(
            slot.claim().is_err(),
            "the manager must serve the current provider's slot"
        );

        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        unsafe { rs_sdk_ffi::dash_sdk_destroy(sdk_handle) };
    }

    /// Persistence and event vtables whose contexts count their releases in
    /// `persistence` and `events`.
    fn counted_callbacks(
        persistence: &AtomicUsize,
        events: &AtomicUsize,
    ) -> (PersistenceCallbacks, EventHandlerCallbacks) {
        let mut persistence_callbacks = persistence_callbacks();
        persistence_callbacks.context = persistence as *const AtomicUsize as *mut c_void;
        persistence_callbacks.release_fn = Some(counting_release);
        let mut event_callbacks = event_callbacks();
        event_callbacks.context = events as *const AtomicUsize as *mut c_void;
        event_callbacks.release_fn = Some(counting_release);
        (persistence_callbacks, event_callbacks)
    }

    /// Only one manager serves an SDK's SPV quorum keys. A second create on
    /// the same SDK is refused before it reads the callback vtables, so Rust
    /// never owns that caller's contexts: Swift releases the contexts it
    /// retained for a failed create, and a release from Rust as well would
    /// free them twice. Destroying the first manager frees the SDK for
    /// another.
    #[test]
    fn should_refuse_a_second_manager_on_one_sdk_without_releasing_its_contexts() {
        let sdk = regtest_sdk_handle(rs_sdk_ffi::dash_sdk_create_spv);
        let (first_persistence, first_events) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let (second_persistence, second_events) = (AtomicUsize::new(0), AtomicUsize::new(0));

        let (persistence, events) = counted_callbacks(&first_persistence, &first_events);
        let mut first = 0;
        assert_eq!(
            create_with_sdk(sdk, &persistence, &events, &mut first).0,
            PlatformWalletFFIResultCode::Success
        );

        let (persistence, events) = counted_callbacks(&second_persistence, &second_events);
        let mut second = 0;
        let (code, message) = create_with_sdk(sdk, &persistence, &events, &mut second);
        assert_eq!(
            code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "a second manager must not serve the same SDK"
        );
        assert!(message.contains("already serves"), "{message}");
        assert_eq!(
            (
                second_persistence.load(Ordering::SeqCst),
                second_events.load(Ordering::SeqCst)
            ),
            (0, 0),
            "a refused create must not release the caller's contexts"
        );

        let result = unsafe { platform_wallet_manager_destroy(first) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            (
                first_persistence.load(Ordering::SeqCst),
                first_events.load(Ordering::SeqCst)
            ),
            (1, 1)
        );

        let mut third = 0;
        assert_eq!(
            create_with_sdk(
                sdk,
                &persistence_callbacks(),
                &event_callbacks(),
                &mut third
            )
            .0,
            PlatformWalletFFIResultCode::Success,
            "destroying the first manager must free the SDK for another"
        );
        let result = unsafe { platform_wallet_manager_destroy(third) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        unsafe { rs_sdk_ffi::dash_sdk_destroy(sdk) };
    }

    /// A create refused after it claimed the SDK's slot, here for a borrowed
    /// callback context or a null out pointer, must leave the slot free: a
    /// slot held by a create that failed would refuse every later manager on
    /// that SDK.
    #[test]
    fn should_free_the_slot_when_a_create_fails_after_claiming_it() {
        let sdk = regtest_sdk_handle(rs_sdk_ffi::dash_sdk_create_spv);

        let mut borrowed = persistence_callbacks();
        borrowed.context = 0xC0FFEEusize as *mut c_void;
        let mut handle = 0;
        let (code, message) = create_with_sdk(sdk, &borrowed, &event_callbacks(), &mut handle);
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert!(message.contains("release_fn"), "{message}");
        assert_eq!(
            create_with_sdk(
                sdk,
                &persistence_callbacks(),
                &event_callbacks(),
                std::ptr::null_mut()
            )
            .0,
            PlatformWalletFFIResultCode::ErrorNullPointer
        );

        let (code, message) = create_with_sdk(
            sdk,
            &persistence_callbacks(),
            &event_callbacks(),
            &mut handle,
        );
        assert_eq!(
            code,
            PlatformWalletFFIResultCode::Success,
            "the refused creates must have left the slot free: {message}"
        );
        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        unsafe { rs_sdk_ffi::dash_sdk_destroy(sdk) };
    }

    #[test]
    fn should_end_asset_lock_waits_without_deadline_through_a_live_handle_only() {
        let sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let callbacks = persistence_callbacks();
        let event_callbacks = event_callbacks();
        let mut handle = 0;
        let result = unsafe {
            platform_wallet_manager_create(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_callbacks,
                &mut handle,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let ended = || {
            PLATFORM_WALLET_MANAGER_STORAGE
                .with_item(handle, |manager| {
                    manager.asset_lock_waits_without_deadline_ended()
                })
                .expect("the handle is live")
        };
        assert!(!ended());

        // Twice: a host may call it again on the way to destroy.
        for _ in 0..2 {
            let result =
                unsafe { platform_wallet_manager_end_asset_lock_waits_without_deadline(handle) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert!(ended());
        }

        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let result =
            unsafe { platform_wallet_manager_end_asset_lock_waits_without_deadline(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
    }

    fn query(handle: Handle) -> PersistenceCapabilitiesFFI {
        let mut out = PersistenceCapabilitiesFFI {
            version: 0,
            reserved: u32::MAX,
            bits: u64::MAX,
        };
        let result = unsafe { platform_wallet_manager_persistence_capabilities(handle, &mut out) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        out
    }

    #[test]
    fn birth_height_override_opt_true_zero_is_some_zero() {
        assert_eq!(birth_height_override_opt(true, 0), Some(0));
    }

    #[test]
    fn birth_height_override_opt_true_value_is_some_value() {
        assert_eq!(birth_height_override_opt(true, 42), Some(42));
    }

    #[test]
    fn birth_height_override_opt_false_is_none_regardless_of_value() {
        assert_eq!(birth_height_override_opt(false, 0), None);
        assert_eq!(birth_height_override_opt(false, 99), None);
    }

    #[test]
    fn unknown_capability_declaration_version_fails_closed() {
        let declaration = PersistenceCapabilitiesFFI {
            version: PERSISTENCE_CAPABILITIES_VERSION + 1,
            reserved: 0,
            bits: u64::MAX,
        };
        assert_eq!(
            persistence_capabilities_declaration(&declaration),
            PersistenceCapabilities::NONE
        );
    }

    #[test]
    fn legacy_create_is_abi_stable_and_fail_closed() {
        assert_legacy_persistence_callbacks_layout();
        let sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let callbacks = persistence_callbacks();
        let event_callbacks = event_callbacks();
        let mut handle = 0;
        let result = unsafe {
            platform_wallet_manager_create(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_callbacks,
                &mut handle,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let out = query(handle);
        assert_eq!(out.version, PERSISTENCE_CAPABILITIES_VERSION);
        assert_eq!(out.reserved, 0);
        assert_eq!(out.bits, 0);

        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    }

    #[test]
    fn additive_create_versions_and_intersects_capabilities() {
        assert_legacy_persistence_callbacks_layout();
        let sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let callbacks = persistence_callbacks();
        let event_callbacks = event_callbacks();
        let declaration = PersistenceCapabilitiesFFI {
            version: PERSISTENCE_CAPABILITIES_VERSION,
            reserved: 0,
            bits: PersistenceCapabilities::ATOMIC_CHANGESETS
                .union(PersistenceCapabilities::INVITATIONS)
                .union(PersistenceCapabilities::DPNS_NAME_STATES)
                .bits(),
        };
        let mut handle = 0;
        let result = unsafe {
            platform_wallet_manager_create_with_persistence_capabilities(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_callbacks,
                &declaration,
                &mut handle,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let out = query(handle);
        assert_eq!(out.version, PERSISTENCE_CAPABILITIES_VERSION);
        assert_eq!(out.reserved, 0);
        // Invitations were declared but lack their required callback, proving
        // the manager query returns the declaration/structure intersection.
        assert_eq!(out.bits, PersistenceCapabilities::ATOMIC_CHANGESETS.bits());

        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    }

    #[test]
    fn extension_create_versions_and_intersects_dpns_callback() {
        let sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let callbacks = persistence_callbacks();
        let event_callbacks = event_callbacks();
        let declaration = PersistenceCapabilitiesFFI {
            version: PERSISTENCE_CAPABILITIES_VERSION,
            reserved: 0,
            bits: PersistenceCapabilities::DPNS_NAME_STATES.bits(),
        };
        let extension = PersistenceCallbacksExtension {
            on_persist_dpns_name_states_fn: Some(persist_dpns_name_states),
            ..Default::default()
        };
        let mut handle = 0;
        let result = unsafe {
            platform_wallet_manager_create_with_persistence_extensions(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_callbacks,
                &declaration,
                &extension,
                &mut handle,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            query(handle).bits,
            PersistenceCapabilities::DPNS_NAME_STATES.bits()
        );

        let result = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    }

    #[test]
    fn short_and_unknown_persistence_extensions_fail_closed() {
        let short = PersistenceCallbacksExtension {
            struct_size: std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_dpns_name_states_fn
            ),
            on_persist_dpns_name_states_fn: Some(persist_dpns_name_states),
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            ..Default::default()
        };
        let unknown = PersistenceCallbacksExtension {
            version: PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION + 1,
            on_persist_dpns_name_states_fn: Some(persist_dpns_name_states),
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            ..Default::default()
        };
        let read_short = unsafe { persistence_extension_callbacks(&short) };
        assert!(read_short.dpns_name_states.is_none());
        assert!(read_short.persist_tracked_masternodes.is_none());
        assert!(read_short.wallet_changeset_sweeps.is_none());
        assert!(read_short.wallet_changeset_chain_lock_height.is_none());
        assert!(read_short.wallet_changeset_utxo_verdicts.is_none());
        assert!(read_short.wallet_dashpay_backfill.is_none());
        let read_unknown = unsafe { persistence_extension_callbacks(&unknown) };
        assert!(read_unknown.dpns_name_states.is_none());
        assert!(read_unknown.load_tracked_masternodes.is_none());
        assert!(read_unknown.wallet_changeset_sweeps.is_none());
        assert!(read_unknown.wallet_changeset_chain_lock_height.is_none());
        assert!(read_unknown.wallet_changeset_utxo_verdicts.is_none());
        assert!(read_unknown.wallet_dashpay_backfill.is_none());
    }

    /// A host whose `struct_size` stops right after the identity
    /// balance-block-time slots (built before the DashPay backfill slot
    /// existed) keeps every earlier slot and simply never has the backfill
    /// slot read; a host declaring the full size yields it.
    #[test]
    fn dashpay_backfill_slot_is_gated_by_struct_size() {
        let without = PersistenceCallbacksExtension {
            struct_size: std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_dashpay_backfill_fn
            ),
            on_persist_wallet_changeset_utxo_verdicts_fn: Some(
                persist_wallet_changeset_utxo_verdicts,
            ),
            on_persist_wallet_dashpay_backfill_fn: Some(persist_wallet_dashpay_backfill),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&without) };
        assert!(read.wallet_changeset_utxo_verdicts.is_some());
        assert!(read.wallet_dashpay_backfill.is_none());

        let with = PersistenceCallbacksExtension {
            on_persist_wallet_dashpay_backfill_fn: Some(persist_wallet_dashpay_backfill),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&with) };
        assert!(read.wallet_dashpay_backfill.is_some());
    }

    /// A host built before the fork slot existed keeps every slot before it.
    /// The slot is never read there, even with something in its place.
    #[test]
    fn should_not_read_the_fork_slot_of_a_host_whose_extension_stops_before_it() {
        unsafe extern "C" fn follow(
            _: *mut c_void,
            _: *const u8,
            _: *const ChainTruncationFFI,
            _: *mut ChainForkPlannerFFI,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn locks(
            _: *mut c_void,
            _: *const u8,
            _: *const [u8; 32],
            _: usize,
        ) -> i32 {
            0
        }
        let mut extension = PersistenceCallbacksExtension {
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            on_persist_chain_truncation_fn: Some(follow),
            on_persist_wallet_changeset_instant_locks_fn: Some(locks),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&extension) };
        assert!(read.persist_chain_truncation.is_some());
        assert!(read.wallet_changeset_instant_locks.is_some());

        extension.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_wallet_changeset_instant_locks_fn
        );
        let read = unsafe { persistence_extension_callbacks(&extension) };
        assert!(read.persist_chain_truncation.is_some());
        assert!(read.wallet_changeset_instant_locks.is_none());

        extension.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_chain_truncation_fn
        );
        let read = unsafe { persistence_extension_callbacks(&extension) };
        assert!(read.persist_chain_truncation.is_none());
        assert!(read.wallet_changeset_sweeps.is_some());
    }

    /// A host built before the slots of the pending broadcasts keeps every slot before them, and
    /// no slot is read past the end of its struct.
    #[test]
    fn should_read_the_pending_broadcast_slots_only_as_far_as_the_host_has_them() {
        unsafe extern "C" fn persist(
            _: *mut c_void,
            _: *const u8,
            _: *const PendingBroadcastFFI,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn load(
            _: *mut c_void,
            _: *const u8,
            _: *mut *const PendingBroadcastFFI,
            _: *mut usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn free(_: *mut c_void, _: *const PendingBroadcastFFI, _: usize) {}
        let mut extension = PersistenceCallbacksExtension {
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            on_persist_wallet_changeset_pending_broadcasts_fn: Some(persist),
            on_load_wallet_pending_broadcasts_fn: Some(load),
            on_load_wallet_pending_broadcasts_free_fn: Some(free),
            ..Default::default()
        };
        let mut present = |struct_size: usize| {
            extension.struct_size = struct_size;
            let read = unsafe { persistence_extension_callbacks(&extension) };
            assert!(read.wallet_changeset_sweeps.is_some());
            [
                read.wallet_changeset_pending_broadcasts.is_some(),
                read.load_wallet_pending_broadcasts.is_some(),
                read.load_wallet_pending_broadcasts_free.is_some(),
            ]
        };

        assert_eq!(
            present(std::mem::size_of::<PersistenceCallbacksExtension>()),
            [true, true, true]
        );
        assert_eq!(
            present(std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_pending_broadcasts_free_fn
            )),
            [true, true, false]
        );
        assert_eq!(
            present(std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_load_wallet_pending_broadcasts_fn
            )),
            [true, false, false]
        );
        assert_eq!(
            present(std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_pending_broadcasts_fn
            )),
            [false, false, false]
        );
    }

    #[test]
    fn should_size_gate_identity_balance_watermark_slots_independently() {
        unsafe extern "C" fn persist(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *const crate::types::BlockTime,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn load(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *mut bool,
            _: *mut crate::types::BlockTime,
        ) -> i32 {
            0
        }
        let mut ext = PersistenceCallbacksExtension {
            on_persist_identity_balance_block_time_fn: Some(persist),
            on_load_identity_balance_block_time_fn: Some(load),
            ..Default::default()
        };
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.persist_identity_balance_block_time.is_some());
        assert!(parsed.load_identity_balance_block_time.is_some());
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_load_identity_balance_block_time_fn
        );
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.persist_identity_balance_block_time.is_some());
        assert!(parsed.load_identity_balance_block_time.is_none());
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_identity_balance_block_time_fn
        );
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.persist_identity_balance_block_time.is_none());
        assert!(parsed.load_identity_balance_block_time.is_none());
    }

    /// The effective capabilities are the declaration intersected with what
    /// the callbacks carry, and the vtable's `release_fn` runs once.
    #[test]
    fn should_compute_the_effective_persistence_capabilities_without_a_manager() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static RELEASES: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn release(_: *mut c_void) {
            RELEASES.fetch_add(1, Ordering::SeqCst);
        }
        let declared = PersistenceCapabilitiesFFI {
            version: PERSISTENCE_CAPABILITIES_VERSION,
            reserved: 0,
            bits: PersistenceCapabilities::ATOMIC_CHANGESETS
                .union(PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE)
                .bits(),
        };
        let extension = PersistenceCallbacksExtension::default();
        let effective = unsafe {
            effective_persistence_capabilities(
                PersistenceCallbacks {
                    context: std::ptr::NonNull::<u8>::dangling().as_ptr().cast(),
                    release_fn: Some(release),
                    on_changeset_begin_fn: Some(begin_changeset),
                    on_changeset_end_fn: Some(end_changeset),
                    ..PersistenceCallbacks::default()
                },
                &declared,
                &extension,
            )
        };
        assert!(effective.contains(PersistenceCapabilities::ATOMIC_CHANGESETS));
        assert!(
            !effective.contains(PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE),
            "declared without the callbacks it needs"
        );
        assert_eq!(RELEASES.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn should_size_gate_private_contact_scan_state_slots_independently() {
        #[allow(clippy::too_many_arguments)]
        unsafe extern "C" fn persist(
            _: *mut c_void,
            _: *const u8,
            _: *const PrivateContactRequestsPositionFFI,
            _: usize,
            _: *const PrivateShieldedAddressFFI,
            _: usize,
            _: *const ContactRequestRemovalFFI,
            _: usize,
            _: *const [u8; 32],
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn load(
            _: *mut c_void,
            _: *const u8,
            _: *mut *const PrivateContactRequestsPositionFFI,
            _: *mut usize,
            _: *mut *const PrivateShieldedAddressFFI,
            _: *mut usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn free(
            _: *mut c_void,
            _: *const PrivateContactRequestsPositionFFI,
            _: usize,
            _: *const PrivateShieldedAddressFFI,
            _: usize,
        ) {
        }
        unsafe extern "C" fn list(_: *mut c_void, _: *mut *const [u8; 32], _: *mut usize) -> i32 {
            0
        }
        unsafe extern "C" fn free_list(_: *mut c_void, _: *const [u8; 32], _: usize) {}
        let mut ext = PersistenceCallbacksExtension {
            on_persist_private_contact_scan_state_fn: Some(persist),
            on_load_private_contact_scan_state_fn: Some(load),
            on_load_private_contact_scan_state_free_fn: Some(free),
            on_load_private_contact_scan_state_wallets_fn: Some(list),
            on_load_private_contact_scan_state_wallets_free_fn: Some(free_list),
            ..Default::default()
        };
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.persist_private_contact_scan_state.is_some());
        assert!(parsed.load_private_contact_scan_state.is_some());
        assert!(parsed.load_private_contact_scan_state_free.is_some());
        assert!(parsed.load_private_contact_scan_state_wallets.is_some());
        assert!(parsed
            .load_private_contact_scan_state_wallets_free
            .is_some());
        // An extension sized before the wallet list leaves both list slots
        // unread.
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_load_private_contact_scan_state_wallets_fn
        );
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.load_private_contact_scan_state_free.is_some());
        assert!(parsed.load_private_contact_scan_state_wallets.is_none());
        assert!(parsed
            .load_private_contact_scan_state_wallets_free
            .is_none());
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_load_private_contact_scan_state_wallets_free_fn
        );
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.load_private_contact_scan_state_wallets.is_some());
        assert!(parsed
            .load_private_contact_scan_state_wallets_free
            .is_none());
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_load_private_contact_scan_state_free_fn
        );
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.load_private_contact_scan_state.is_some());
        assert!(parsed.load_private_contact_scan_state_free.is_none());
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_private_contact_scan_state_fn
        );
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.persist_private_contact_scan_state.is_none());
        assert!(parsed.load_private_contact_scan_state.is_none());
        assert!(parsed.load_private_contact_scan_state_free.is_none());
    }

    #[test]
    fn should_size_gate_asset_lock_operation_id_slots_independently() {
        unsafe extern "C" fn persist(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *const u8,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn load(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *mut bool,
            _: *mut u8,
        ) -> i32 {
            0
        }
        let mut ext = PersistenceCallbacksExtension {
            on_persist_asset_lock_operation_id_fn: Some(persist),
            on_load_asset_lock_operation_id_fn: Some(load),
            ..Default::default()
        };
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.persist_asset_lock_operation_id.is_some());
        assert!(parsed.load_asset_lock_operation_id.is_some());
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_load_asset_lock_operation_id_fn
        );
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.persist_asset_lock_operation_id.is_some());
        assert!(parsed.load_asset_lock_operation_id.is_none());
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_asset_lock_operation_id_fn
        );
        let parsed = unsafe { persistence_extension_callbacks(&ext) };
        assert!(parsed.persist_asset_lock_operation_id.is_none());
        assert!(parsed.load_asset_lock_operation_id.is_none());
    }

    /// Each transaction-accounting slot is read only when the host's
    /// `struct_size` covers it, so a host built before any of them simply
    /// never has them read.
    #[test]
    fn should_size_gate_transaction_accounting_slots_independently() {
        use crate::core_wallet_types::{CoreHistoryTransactionFFI, TransactionAccountingFFI};
        unsafe extern "C" fn persist(
            _: *mut c_void,
            _: *const u8,
            _: *const TransactionAccountingFFI,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn load(
            _: *mut c_void,
            _: *const u8,
            _: *mut bool,
            _: *mut *const CoreHistoryTransactionFFI,
            _: *mut usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn free(_: *mut c_void, _: *const CoreHistoryTransactionFFI, _: usize) {}
        unsafe extern "C" fn accounted(_: *mut c_void, _: *const u8) -> i32 {
            0
        }
        let mut ext = PersistenceCallbacksExtension {
            on_persist_transaction_accounting_fn: Some(persist),
            on_load_core_history_for_accounting_fn: Some(load),
            on_load_core_history_for_accounting_free_fn: Some(free),
            on_persist_core_history_accounted_fn: Some(accounted),
            ..Default::default()
        };
        let present = |ext: &PersistenceCallbacksExtension| {
            let parsed = unsafe { persistence_extension_callbacks(ext) };
            [
                parsed.persist_transaction_accounting.is_some(),
                parsed.load_core_history_for_accounting.is_some(),
                parsed.load_core_history_for_accounting_free.is_some(),
                parsed.persist_core_history_accounted.is_some(),
            ]
        };
        assert_eq!(present(&ext), [true; 4]);
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_core_history_accounted_fn
        );
        assert_eq!(present(&ext), [true, true, true, false]);
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_load_core_history_for_accounting_free_fn
        );
        assert_eq!(present(&ext), [true, true, false, false]);
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_load_core_history_for_accounting_fn
        );
        assert_eq!(present(&ext), [true, false, false, false]);
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_transaction_accounting_fn
        );
        assert_eq!(present(&ext), [false; 4]);
    }

    /// The Platform-address recipient slots come after every slot v5.2-dev
    /// already ships, so a host built to that layout, whose `struct_size`
    /// ends at the core-history slot, never has them read.
    #[test]
    fn should_size_gate_platform_address_recipient_slots_after_shipped_slots() {
        unsafe extern "C" fn persist(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *const u8,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn load(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *mut bool,
            _: *mut u8,
            _: usize,
            _: *mut usize,
        ) -> i32 {
            0
        }
        let mut ext = PersistenceCallbacksExtension {
            on_persist_asset_lock_platform_address_recipients_fn: Some(persist),
            on_load_asset_lock_platform_address_recipients_fn: Some(load),
            ..Default::default()
        };
        let present = |ext: &PersistenceCallbacksExtension| {
            let parsed = unsafe { persistence_extension_callbacks(ext) };
            [
                parsed
                    .persist_asset_lock_platform_address_recipients
                    .is_some(),
                parsed.load_asset_lock_platform_address_recipients.is_some(),
            ]
        };
        assert_eq!(present(&ext), [true; 2]);
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_load_asset_lock_platform_address_recipients_fn
        );
        assert_eq!(present(&ext), [true, false]);
        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_core_history_accounted_fn
        ) + std::mem::size_of::<Option<PersistCoreHistoryAccountedFn>>();
        assert_eq!(present(&ext), [false; 2]);
    }

    /// A host whose `struct_size` stops right after the chainlock-height
    /// slot (built before the credit-verdict slot existed) keeps every
    /// earlier slot and simply never has the verdict slot read; a host
    /// declaring the full size yields it.
    #[test]
    fn utxo_verdict_slot_is_gated_by_struct_size() {
        let without = PersistenceCallbacksExtension {
            struct_size: std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_wallet_changeset_utxo_verdicts_fn
            ),
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            on_persist_wallet_changeset_chain_lock_height_fn: Some(
                persist_wallet_changeset_chain_lock_height,
            ),
            on_persist_wallet_changeset_utxo_verdicts_fn: Some(
                persist_wallet_changeset_utxo_verdicts,
            ),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&without) };
        assert!(read.wallet_changeset_sweeps.is_some());
        assert!(read.wallet_changeset_chain_lock_height.is_some());
        assert!(read.wallet_changeset_utxo_verdicts.is_none());

        let with = PersistenceCallbacksExtension {
            on_persist_wallet_changeset_utxo_verdicts_fn: Some(
                persist_wallet_changeset_utxo_verdicts,
            ),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&with) };
        assert!(read.wallet_changeset_utxo_verdicts.is_some());
    }

    /// A host whose `struct_size` stops right before the pool-reset slot
    /// (built before it existed) keeps every earlier slot and is never asked
    /// to reset a pool; a host declaring the full size yields the slot.
    #[test]
    fn should_gate_the_account_pool_reset_slot_by_struct_size() {
        use crate::core_wallet_types::OutPointFFI;
        use crate::wallet_restore_types::AccountSpecFFI;

        unsafe extern "C" fn free_locks(_: *mut c_void, _: *const OutPointFFI, _: usize) {}
        unsafe extern "C" fn reset(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountSpecFFI,
            _: usize,
        ) -> i32 {
            0
        }
        let mut ext = PersistenceCallbacksExtension {
            on_load_wallet_locked_outpoints_free_fn: Some(free_locks),
            on_reset_account_address_pools_fn: Some(reset),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&ext) };
        assert!(read.load_wallet_locked_outpoints_free.is_some());
        assert!(read.reset_account_address_pools.is_some());

        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_reset_account_address_pools_fn
        );
        let read = unsafe { persistence_extension_callbacks(&ext) };
        assert!(read.load_wallet_locked_outpoints_free.is_some());
        assert!(read.reset_account_address_pools.is_none());
    }

    /// A host built before the `P2pqkh` platform address trio existed stops
    /// its `struct_size` at the first of the three slots: none is read, so
    /// the capability cannot be attested and the wallet holds no such
    /// address. A host declaring the full size yields all three.
    #[test]
    fn should_size_gate_the_p2pqkh_address_slots() {
        unsafe extern "C" fn persist(
            _context: *mut c_void,
            _wallet_id: *const u8,
            _entries: *const P2pqkhAddressEntryFFI,
            _entries_count: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn load(
            _context: *mut c_void,
            _wallet_id: *const u8,
            _out_entries: *mut *const P2pqkhAddressEntryFFI,
            _out_count: *mut usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn free(
            _context: *mut c_void,
            _entries: *const P2pqkhAddressEntryFFI,
            _count: usize,
        ) {
        }
        let wired = PersistenceCallbacksExtension {
            on_persist_p2pqkh_addresses_fn: Some(persist),
            on_load_wallet_p2pqkh_addresses_fn: Some(load),
            on_load_wallet_p2pqkh_addresses_free_fn: Some(free),
            ..Default::default()
        };

        let before = PersistenceCallbacksExtension {
            struct_size: std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_p2pqkh_addresses_fn
            ),
            ..wired
        };
        let read = unsafe { persistence_extension_callbacks(&before) };
        assert!(read.persist_p2pqkh_addresses.is_none());
        assert!(read.load_wallet_p2pqkh_addresses.is_none());
        assert!(read.load_wallet_p2pqkh_addresses_free.is_none());

        let read = unsafe { persistence_extension_callbacks(&wired) };
        assert!(read.persist_p2pqkh_addresses.is_some());
        assert!(read.load_wallet_p2pqkh_addresses.is_some());
        assert!(read.load_wallet_p2pqkh_addresses_free.is_some());
    }

    /// A host whose `struct_size` stops right before the account-balance
    /// slot (built before it existed) keeps every earlier slot and never has
    /// the balance slot read, so its stored account balances stay as they
    /// are; a host declaring the full size yields the slot.
    #[test]
    fn should_gate_the_account_balance_slot_by_struct_size() {
        use crate::core_wallet_types::AccountBalanceChangeFFI;

        unsafe extern "C" fn load_recipient(
            _: *mut c_void,
            _: *const u8,
            _: *const u8,
            _: *mut bool,
            _: *mut u8,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn persist_balances(
            _: *mut c_void,
            _: *const u8,
            _: *const AccountBalanceChangeFFI,
            _: usize,
        ) -> i32 {
            0
        }
        let mut ext = PersistenceCallbacksExtension {
            on_load_asset_lock_identity_recipient_fn: Some(load_recipient),
            on_persist_wallet_changeset_account_balances_fn: Some(persist_balances),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&ext) };
        assert!(read.load_asset_lock_identity_recipient.is_some());
        assert!(read.wallet_changeset_account_balances.is_some());

        ext.struct_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_wallet_changeset_account_balances_fn
        );
        let read = unsafe { persistence_extension_callbacks(&ext) };
        assert!(read.load_asset_lock_identity_recipient.is_some());
        assert!(read.wallet_changeset_account_balances.is_none());
    }

    /// A caller whose `struct_size` covers only the dpns field (an
    /// older host recompiled before the tracked-masternode trio existed)
    /// yields the dpns callback and nothing else — additive size gating.
    #[test]
    fn dpns_only_sized_extension_reads_only_the_dpns_field() {
        let ext = DpnsOnlyPersistenceCallbacksExtension {
            struct_size: std::mem::size_of::<DpnsOnlyPersistenceCallbacksExtension>(),
            version: PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION,
            reserved: 0,
            on_persist_dpns_name_states_fn: Some(persist_dpns_name_states),
        };
        assert_eq!(
            ext.struct_size,
            std::mem::offset_of!(
                PersistenceCallbacksExtension,
                on_persist_tracked_masternodes_fn
            )
        );
        let read = unsafe {
            persistence_extension_callbacks(
                (&ext as *const DpnsOnlyPersistenceCallbacksExtension).cast(),
            )
        };
        assert!(read.dpns_name_states.is_some());
        assert!(read.persist_tracked_masternodes.is_none());
        assert!(read.load_tracked_masternodes.is_none());
        assert!(read.load_tracked_masternodes_free.is_none());
        assert!(read.wallet_changeset_sweeps.is_none());
        assert!(read.wallet_changeset_chain_lock_height.is_none());
    }

    unsafe extern "C" fn dpns_marketplace_sync_completed(
        _context: *mut c_void,
        _results: *const crate::event_handler::DpnsSyncWalletResultFFI,
        _count: usize,
        _sync_unix_seconds: u64,
    ) {
    }

    unsafe extern "C" fn shielded_balance_changed(
        _context: *mut c_void,
        _update: *const crate::shielded_types::ShieldedBalanceUpdateFFI,
    ) {
    }

    /// The event extension as a host compiled before the shielded balance
    /// slot existed lays it out.
    #[repr(C)]
    struct DpnsOnlyEventCallbacksExtension {
        struct_size: usize,
        version: u32,
        reserved: u32,
        on_dpns_marketplace_sync_completed_fn: Option<DpnsMarketplaceSyncCompletedFn>,
    }

    unsafe extern "C" fn pending_operation_resolved(
        _context: *mut c_void,
        _operation: *const crate::pending_operations::PendingOperationFFI,
    ) {
    }

    /// The event extension as a host compiled before the pending operation
    /// slot existed lays it out.
    #[repr(C)]
    struct BalanceEventCallbacksExtension {
        struct_size: usize,
        version: u32,
        reserved: u32,
        on_dpns_marketplace_sync_completed_fn: Option<DpnsMarketplaceSyncCompletedFn>,
        on_shielded_balance_changed_fn: Option<ShieldedBalanceChangedFn>,
        on_platform_address_sync_pass_completed_fn: Option<PlatformAddressSyncPassCompletedFn>,
    }

    /// The pending operation slot is read only when the host's `struct_size`
    /// covers it: an extension sized before the slot keeps its earlier
    /// callbacks and never has the new slot read.
    #[test]
    fn should_read_the_pending_operation_slot_only_when_the_event_extension_covers_it() {
        let full = EventHandlerCallbacksExtension {
            on_pending_operation_resolved_fn: Some(pending_operation_resolved),
            ..EventHandlerCallbacksExtension::default()
        };
        let read = unsafe { event_extension_callbacks(&full) };
        assert!(read.pending_operation_resolved.is_some());

        let older = BalanceEventCallbacksExtension {
            struct_size: std::mem::size_of::<BalanceEventCallbacksExtension>(),
            version: PLATFORM_WALLET_EVENT_CALLBACKS_EXTENSION_VERSION,
            reserved: 0,
            on_dpns_marketplace_sync_completed_fn: Some(dpns_marketplace_sync_completed),
            on_shielded_balance_changed_fn: Some(shielded_balance_changed),
            on_platform_address_sync_pass_completed_fn: Some(platform_address_sync_pass_completed),
        };
        assert_eq!(
            older.struct_size,
            std::mem::offset_of!(
                EventHandlerCallbacksExtension,
                on_pending_operation_resolved_fn
            )
        );
        let read = unsafe {
            event_extension_callbacks((&older as *const BalanceEventCallbacksExtension).cast())
        };
        assert!(read.dpns_marketplace_sync_completed.is_some());
        assert!(read.shielded_balance_changed.is_some());
        assert!(read.platform_address_sync_pass_completed.is_some());
        assert!(read.pending_operation_resolved.is_none());
    }

    /// The options name the host's store, or with a null table keep pending
    /// operations in memory by the host's choice. Options this build cannot
    /// read in full are refused: dropping the store would keep pending
    /// operations in memory without the host knowing.
    #[test]
    fn should_refuse_options_it_cannot_read_instead_of_dropping_the_store() {
        let read = |options: &PlatformWalletManagerOptionsFFI| {
            unsafe { pending_operation_rows(options) }
                .map(|rows| rows.is_some())
                .map_err(|mut refused| {
                    let code = refused.code;
                    unsafe { platform_wallet_ffi_result_free(&mut refused) };
                    code
                })
        };
        let host = TestHost::default();
        let table = host.callbacks();
        let named = PlatformWalletManagerOptionsFFI {
            pending_operation_store: &table,
            ..PlatformWalletManagerOptionsFFI::default()
        };

        assert_eq!(read(&PlatformWalletManagerOptionsFFI::default()), Ok(false));
        assert_eq!(read(&named), Ok(true));
        assert_eq!(
            read(&PlatformWalletManagerOptionsFFI {
                version: PLATFORM_WALLET_MANAGER_OPTIONS_VERSION + 1,
                ..named
            }),
            Err(PlatformWalletFFIResultCode::ErrorInvalidParameter)
        );
        assert_eq!(
            read(&PlatformWalletManagerOptionsFFI {
                struct_size: std::mem::offset_of!(
                    PlatformWalletManagerOptionsFFI,
                    pending_operation_store
                ),
                ..named
            }),
            Err(PlatformWalletFFIResultCode::ErrorInvalidParameter)
        );
        let short = PendingOperationStoreCallbacksFFI {
            struct_size: 8,
            ..table
        };
        assert_eq!(
            read(&PlatformWalletManagerOptionsFFI {
                pending_operation_store: &short,
                ..named
            }),
            Err(PlatformWalletFFIResultCode::ErrorInvalidParameter)
        );
    }

    /// `platform_wallet_manager_create_with_sdk_and_options` over `host`,
    /// returning the result's code.
    fn create_with_options(
        sdk: *mut rs_sdk_ffi::SDKHandle,
        host: Option<&TestHost>,
        out_handle: *mut Handle,
    ) -> PlatformWalletFFIResultCode {
        let capabilities = PersistenceCapabilitiesFFI {
            version: PERSISTENCE_CAPABILITIES_VERSION,
            reserved: 0,
            bits: 0,
        };
        let table = host.map(TestHost::callbacks);
        let options = PlatformWalletManagerOptionsFFI {
            pending_operation_store: table
                .as_ref()
                .map_or(std::ptr::null(), |table| table as *const _),
            ..PlatformWalletManagerOptionsFFI::default()
        };
        let mut result = unsafe {
            platform_wallet_manager_create_with_sdk_and_options(
                sdk,
                &persistence_callbacks(),
                &event_callbacks(),
                &capabilities,
                &PersistenceCallbacksExtension::default(),
                &EventHandlerCallbacksExtension::default(),
                &options,
                out_handle,
            )
        };
        let code = result.code;
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        code
    }

    /// Where a manager keeps its pending operations.
    fn store_status(manager: Handle) -> PendingOperationStoreStatusFFI {
        let mut status = PendingOperationStoreStatusFFI::InMemory;
        let result =
            unsafe { platform_wallet_manager_pending_operation_store_status(manager, &mut status) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        status
    }

    /// The code of listing the pending operations of a wallet.
    fn list_code(manager: Handle) -> PlatformWalletFFIResultCode {
        let wallet = [3u8; 32];
        let mut rows = std::ptr::null_mut();
        let mut count = 0;
        let mut result = unsafe {
            platform_wallet_manager_pending_operations(
                manager,
                wallet.as_ptr(),
                &mut rows,
                &mut count,
            )
        };
        let code = result.code;
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        unsafe { platform_wallet_pending_operations_free(rows, count) };
        code
    }

    /// A manager keeps its pending operations in memory when no store was
    /// given and in the host's rows when one was. A host that fails refuses
    /// what needed it, and the manager never keeps the operations in memory
    /// instead; once the host works again, so does the same manager.
    #[test]
    fn should_create_a_manager_that_reports_where_its_pending_operations_are() {
        let sdk = regtest_sdk_handle(rs_sdk_ffi::dash_sdk_create_trusted);
        let mut in_memory = 0;
        assert_eq!(
            create_with_options(sdk, None, &mut in_memory),
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            store_status(in_memory),
            PendingOperationStoreStatusFFI::InMemory
        );
        assert_eq!(list_code(in_memory), PlatformWalletFFIResultCode::Success);
        let result = unsafe { platform_wallet_manager_destroy(in_memory) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);

        let host = TestHost::default();
        let mut on_host = 0;
        assert_eq!(
            create_with_options(sdk, Some(&host), &mut on_host),
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(store_status(on_host), PendingOperationStoreStatusFFI::Host);
        assert_eq!(list_code(on_host), PlatformWalletFFIResultCode::Success);

        *host.failing.lock().expect("failing") = Some("the disk is full".to_string());
        assert_eq!(
            list_code(on_host),
            PlatformWalletFFIResultCode::ErrorPendingOperationStore
        );
        assert_eq!(store_status(on_host), PendingOperationStoreStatusFFI::Host);
        *host.failing.lock().expect("failing") = None;
        assert_eq!(list_code(on_host), PlatformWalletFFIResultCode::Success);

        let result = unsafe { platform_wallet_manager_destroy(on_host) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        unsafe { rs_sdk_ffi::dash_sdk_destroy(sdk) };
    }

    /// Giving up on an operation waits for the wallet, and a callback of the
    /// wallet runs inside a runtime, where blocking on one panics. A host may
    /// call it there: the wait is on a thread of its own.
    #[test]
    fn should_answer_a_give_up_called_inside_a_runtime() {
        let sdk = regtest_sdk_handle(rs_sdk_ffi::dash_sdk_create_trusted);
        let mut manager = 0;
        assert_eq!(
            create_with_options(sdk, None, &mut manager),
            PlatformWalletFFIResultCode::Success
        );

        let mut result = runtime().block_on(async {
            unsafe {
                platform_wallet_manager_abandon_pending_operation(
                    manager,
                    [1u8; 32].as_ptr(),
                    [2u8; 16].as_ptr(),
                    true,
                )
            }
        });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPendingOperationNotAbandoned
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        let result = unsafe { platform_wallet_manager_destroy(manager) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        unsafe { rs_sdk_ffi::dash_sdk_destroy(sdk) };
    }

    /// The shielded balance slot is read only when the host's `struct_size`
    /// covers it and the version is known: an extension sized before the
    /// slot keeps its DPNS callback and never has the new slot read, and an
    /// unknown version yields nothing.
    #[test]
    fn should_read_the_shielded_balance_slot_only_when_the_event_extension_covers_it() {
        let full = EventHandlerCallbacksExtension {
            on_dpns_marketplace_sync_completed_fn: Some(dpns_marketplace_sync_completed),
            on_shielded_balance_changed_fn: Some(shielded_balance_changed),
            ..EventHandlerCallbacksExtension::default()
        };
        let read = unsafe { event_extension_callbacks(&full) };
        assert!(read.dpns_marketplace_sync_completed.is_some());
        assert!(read.shielded_balance_changed.is_some());

        let older = DpnsOnlyEventCallbacksExtension {
            struct_size: std::mem::size_of::<DpnsOnlyEventCallbacksExtension>(),
            version: PLATFORM_WALLET_EVENT_CALLBACKS_EXTENSION_VERSION,
            reserved: 0,
            on_dpns_marketplace_sync_completed_fn: Some(dpns_marketplace_sync_completed),
        };
        assert_eq!(
            older.struct_size,
            std::mem::offset_of!(
                EventHandlerCallbacksExtension,
                on_shielded_balance_changed_fn
            )
        );
        let read = unsafe {
            event_extension_callbacks((&older as *const DpnsOnlyEventCallbacksExtension).cast())
        };
        assert!(read.dpns_marketplace_sync_completed.is_some());
        assert!(read.shielded_balance_changed.is_none());

        let unknown = EventHandlerCallbacksExtension {
            version: PLATFORM_WALLET_EVENT_CALLBACKS_EXTENSION_VERSION + 1,
            ..full
        };
        let read = unsafe { event_extension_callbacks(&unknown) };
        assert!(read.dpns_marketplace_sync_completed.is_none());
        assert!(read.shielded_balance_changed.is_none());
    }

    unsafe extern "C" fn platform_address_sync_pass_completed(
        _context: *mut c_void,
        _results: *const PlatformAddressSyncWalletResultFFI,
        _count: usize,
        _sync_unix_seconds: u64,
        _pass_id: u64,
    ) {
    }

    /// The event extension as a host compiled before the platform-address
    /// sync pass slot existed lays it out.
    #[repr(C)]
    struct ShieldedBalanceEventCallbacksExtension {
        struct_size: usize,
        version: u32,
        reserved: u32,
        on_dpns_marketplace_sync_completed_fn: Option<DpnsMarketplaceSyncCompletedFn>,
        on_shielded_balance_changed_fn: Option<ShieldedBalanceChangedFn>,
    }

    /// The platform-address sync pass slot is read only when the host's
    /// `struct_size` covers it: an extension that stops before it, whether
    /// laid out by an older host or declared short with the slot set, leaves
    /// it `None` and keeps the earlier slots, so that host keeps the legacy
    /// callback.
    #[test]
    fn should_read_the_platform_address_sync_pass_slot_only_when_the_event_extension_covers_it() {
        let full = EventHandlerCallbacksExtension {
            on_dpns_marketplace_sync_completed_fn: Some(dpns_marketplace_sync_completed),
            on_shielded_balance_changed_fn: Some(shielded_balance_changed),
            on_platform_address_sync_pass_completed_fn: Some(platform_address_sync_pass_completed),
            ..EventHandlerCallbacksExtension::default()
        };
        let read = unsafe { event_extension_callbacks(&full) };
        assert!(read.dpns_marketplace_sync_completed.is_some());
        assert!(read.shielded_balance_changed.is_some());
        assert!(read.platform_address_sync_pass_completed.is_some());

        let older = ShieldedBalanceEventCallbacksExtension {
            struct_size: std::mem::size_of::<ShieldedBalanceEventCallbacksExtension>(),
            version: PLATFORM_WALLET_EVENT_CALLBACKS_EXTENSION_VERSION,
            reserved: 0,
            on_dpns_marketplace_sync_completed_fn: Some(dpns_marketplace_sync_completed),
            on_shielded_balance_changed_fn: Some(shielded_balance_changed),
        };
        let slot_offset = std::mem::offset_of!(
            EventHandlerCallbacksExtension,
            on_platform_address_sync_pass_completed_fn
        );
        assert_eq!(older.struct_size, slot_offset);
        let read = unsafe {
            event_extension_callbacks(
                (&older as *const ShieldedBalanceEventCallbacksExtension).cast(),
            )
        };
        assert!(read.dpns_marketplace_sync_completed.is_some());
        assert!(read.shielded_balance_changed.is_some());
        assert!(read.platform_address_sync_pass_completed.is_none());

        // The slot is set but the declared size stops before it: the gate
        // must refuse it without looking.
        let short = EventHandlerCallbacksExtension {
            struct_size: slot_offset,
            ..full
        };
        let read = unsafe { event_extension_callbacks(&short) };
        assert!(read.dpns_marketplace_sync_completed.is_some());
        assert!(read.shielded_balance_changed.is_some());
        assert!(read.platform_address_sync_pass_completed.is_none());
    }

    /// The exact cross-version pairing the size-negotiated extension
    /// exists for: a host built when the extension ended at an earlier
    /// slot declares that smaller `struct_size` — bytes it filled with a
    /// live callback are still bytes, so nothing but the declared size
    /// distinguishes it from a current struct. Every later slot must be
    /// refused, never read (reading it would be exactly the
    /// past-the-allocation dereference the changeset struct could not
    /// prevent), while every slot the size does prove keeps working.
    /// Walks each historical boundary: DPNS-only, the tracked-masternode
    /// trio, the sweeps slot, and the terminal chainlock-height slot.
    #[test]
    fn a_legacy_sized_extension_refuses_the_sweeps_slot_but_keeps_dpns() {
        // DPNS-era host: everything after the DPNS slot is refused.
        let legacy_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_tracked_masternodes_fn
        );
        let legacy = PersistenceCallbacksExtension {
            struct_size: legacy_size,
            on_persist_dpns_name_states_fn: Some(persist_dpns_name_states),
            // Set in the fixture to prove the gate never LOOKS: were the
            // size check wrong, the read would find a live pointer and the
            // assertion below would catch it.
            on_persist_tracked_masternodes_fn: Some(persist_tracked_masternodes),
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&legacy) };
        assert!(read.dpns_name_states.is_some());
        assert!(read.persist_tracked_masternodes.is_none());
        assert!(read.load_tracked_masternodes.is_none());
        assert!(read.load_tracked_masternodes_free.is_none());
        assert!(read.wallet_changeset_sweeps.is_none());
        assert!(read.wallet_changeset_chain_lock_height.is_none());

        // A host built when the extension ended at the tracked-masternode
        // trio: the trio negotiates, the sweeps and chainlock-height
        // slots are refused, never read.
        let masternodes_era_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_wallet_changeset_sweeps_fn
        );
        let masternodes_era = PersistenceCallbacksExtension {
            struct_size: masternodes_era_size,
            on_persist_dpns_name_states_fn: Some(persist_dpns_name_states),
            on_persist_tracked_masternodes_fn: Some(persist_tracked_masternodes),
            on_load_tracked_masternodes_fn: Some(load_tracked_masternodes),
            on_load_tracked_masternodes_free_fn: Some(load_tracked_masternodes_free),
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&masternodes_era) };
        assert!(read.dpns_name_states.is_some());
        assert!(read.persist_tracked_masternodes.is_some());
        assert!(read.load_tracked_masternodes.is_some());
        assert!(read.load_tracked_masternodes_free.is_some());
        assert!(read.wallet_changeset_sweeps.is_none());
        assert!(read.wallet_changeset_chain_lock_height.is_none());

        // A host built when the extension ended at the sweeps slot: sweeps
        // negotiate, the chainlock-height slot is refused, never read.
        let sweeps_era_size = std::mem::offset_of!(
            PersistenceCallbacksExtension,
            on_persist_wallet_changeset_chain_lock_height_fn
        );
        let sweeps_era = PersistenceCallbacksExtension {
            struct_size: sweeps_era_size,
            on_persist_dpns_name_states_fn: Some(persist_dpns_name_states),
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            on_persist_wallet_changeset_chain_lock_height_fn: Some(
                persist_wallet_changeset_chain_lock_height,
            ),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&sweeps_era) };
        assert!(read.dpns_name_states.is_some());
        assert!(read.wallet_changeset_sweeps.is_some());
        assert!(read.wallet_changeset_chain_lock_height.is_none());

        let current = PersistenceCallbacksExtension {
            on_persist_dpns_name_states_fn: Some(persist_dpns_name_states),
            on_persist_tracked_masternodes_fn: Some(persist_tracked_masternodes),
            on_load_tracked_masternodes_fn: Some(load_tracked_masternodes),
            on_load_tracked_masternodes_free_fn: Some(load_tracked_masternodes_free),
            on_persist_wallet_changeset_sweeps_fn: Some(persist_wallet_changeset_sweeps),
            on_persist_wallet_changeset_chain_lock_height_fn: Some(
                persist_wallet_changeset_chain_lock_height,
            ),
            ..Default::default()
        };
        let read = unsafe { persistence_extension_callbacks(&current) };
        assert!(read.persist_tracked_masternodes.is_some());
        assert!(read.wallet_changeset_sweeps.is_some());
        assert!(read.wallet_changeset_chain_lock_height.is_some());
    }
    /// A query whose account tag this build cannot map must not fail the
    /// batch: the classifier's own answer for anything it cannot name is
    /// `Unknown`, and the store row behind the query is durable, so a batch
    /// failure would repeat on every reconcile run with the same page.
    #[test]
    fn classify_outpoints_answers_unknown_for_an_unmappable_account_tag() {
        use crate::core_wallet_types::{OutPointFFI, OutpointOwnershipQueryFFI};
        use crate::txo_reconcile::{
            platform_wallet_txo_reconcile_classify_outpoints,
            platform_wallet_txo_reconcile_held_verdicts_free, TxoReconcileHeldVerdictsFFI,
        };
        use platform_wallet::manager::txo_reconcile::TxoReconcileFinish;
        let sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        let callbacks = persistence_callbacks();
        let event_cbs = event_callbacks();
        let mut handle = 0;
        let created = unsafe {
            platform_wallet_manager_create(
                &sdk as *const Sdk as *const c_void,
                &callbacks,
                &event_cbs,
                &mut handle,
            )
        };
        assert_eq!(created.code, PlatformWalletFFIResultCode::Success);
        let wallet_id = [0x11u8; 32];
        let script = [0x76u8, 0xa9, 0x14];
        let query = |type_tag: u8| OutpointOwnershipQueryFFI {
            type_tag,
            standard_tag: 0,
            index: 0,
            registration_index: 0,
            key_class: 0,
            user_identity_id: [0; 32],
            friend_identity_id: [0; 32],
            outpoint: OutPointFFI {
                txid: [0x22; 32],
                vout: 0,
            },
            script_pubkey: script.as_ptr(),
            script_pubkey_len: script.len(),
        };
        // An identity-key account tag, a mappable BIP44 tag, and a tag from
        // the future, in one batch.
        let queries = [query(15), query(0), query(200)];
        // The classifier answers only a wallet that holds a run claim, and
        // holds nothing otherwise; every slot still reads Unknown.
        let mut out = [0xFFu8; 3];
        let mut held: *mut TxoReconcileHeldVerdictsFFI = std::ptr::null_mut();
        let result = unsafe {
            platform_wallet_txo_reconcile_classify_outpoints(
                handle,
                wallet_id.as_ptr(),
                queries.as_ptr(),
                queries.len(),
                out.as_mut_ptr(),
                &mut false,
                &mut held,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert_eq!(out, [0, 0, 0]);
        assert!(held.is_null());

        // With a run claim, an unmappable tag degrades that query to
        // Unknown rather than failing the batch, every slot is answered and
        // the guard comes back.
        let reconciler = PLATFORM_WALLET_MANAGER_STORAGE
            .with_item(handle, |m| m.txo_reconciler())
            .expect("manager");
        assert!(reconciler.claim_without_gate(&wallet_id, 0).is_some());
        let mut out = [0xFFu8; 3];
        let result = unsafe {
            platform_wallet_txo_reconcile_classify_outpoints(
                handle,
                wallet_id.as_ptr(),
                queries.as_ptr(),
                queries.len(),
                out.as_mut_ptr(),
                &mut false,
                &mut held,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out, [0, 0, 0]);
        assert!(!held.is_null());
        unsafe { platform_wallet_txo_reconcile_held_verdicts_free(held) };
        reconciler.finish(&wallet_id, TxoReconcileFinish::NotRun);
        let destroyed = unsafe { platform_wallet_manager_destroy(handle) };
        assert_eq!(destroyed.code, PlatformWalletFFIResultCode::Success);
    }
}

#[cfg(test)]
mod resync_wallet_tests {
    use super::*;
    use crate::error::PlatformWalletFFIResultCode;
    use crate::test_fixtures::{mock_manager_with, noop_persister};

    #[test]
    fn should_refuse_an_unknown_wallet_and_a_null_id() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager_with(noop_persister()));
        let unknown =
            unsafe { platform_wallet_manager_resync_wallet(handle, [0x77u8; 32].as_ptr()) };
        assert_ne!(unknown.code, PlatformWalletFFIResultCode::Success);
        let null = unsafe { platform_wallet_manager_resync_wallet(handle, std::ptr::null()) };
        assert_eq!(null.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }
}

/// Wallet-generation teardown vs. the deferred-payment registry
/// (`dashpay/platform#4185`).
///
/// The invariant every test here defends is one sentence: **no deferred-payment
/// token for a wallet that is not currently registered in the manager is ever
/// actionable.** Removal and the registry sweep used to be two independent steps
/// with the removal's own `.await`s in the gap, and `register` could land after
/// the sweep, so the invariant held only by timing.
///
/// These drive [`remove_wallet_and_tear_down_generation`] — the exact sequence
/// `platform_wallet_manager_remove_wallet` runs — rather than the `extern "C"`
/// wrapper, because the FFI handle storage is pinned to `FFIPersister` while the
/// wallet fixture uses the in-crate test persister. The wrapper adds only handle
/// resolution and error-code mapping on top.
#[cfg(test)]
mod remove_wallet_lifecycle_tests {
    use super::*;
    use crate::core_wallet::signed_payment::SIGNED_PAYMENT_REGISTRY;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
    use platform_wallet::test_support::test_platform_wallet_manager;
    use platform_wallet::{
        CoreWallet, ReservationToken, SignedCoreTransaction, SignedPaymentError,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn dummy_tx() -> dashcore::Transaction {
        dashcore::Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        }
    }

    /// Mint a token against `core`. The dummy tx reserved nothing (height 0, no
    /// funding token), so these tests exercise the lifecycle guards rather than
    /// the age or owner guard.
    fn register_token(
        core: &CoreWallet<platform_wallet::broadcaster::SpvBroadcaster>,
    ) -> ReservationToken {
        SIGNED_PAYMENT_REGISTRY
            .register(
                core.clone(),
                SignedCoreTransaction::new_for_test(
                    dummy_tx(),
                    0,
                    vec![AccountTypePreference::BIP44
                        .account_type(ChildIndex::ZERO)
                        .expect("single account")],
                    0,
                    None,
                    core.test_generation_marker(),
                ),
            )
            .expect("register binds to the finalizing generation")
    }

    /// A token is dead iff broadcasting it reports it as unknown/consumed. Token-
    /// scoped on purpose: the registry is a process-global shared with every
    /// other test in the binary, so `outstanding()` deltas are not reliable under
    /// the default parallel test harness.
    async fn assert_token_is_gone(
        token: ReservationToken,
        core: &CoreWallet<platform_wallet::broadcaster::SpvBroadcaster>,
    ) {
        match SIGNED_PAYMENT_REGISTRY.broadcast(token, core).await {
            Err(SignedPaymentError::StaleToken(t)) if t == token => {}
            other => panic!("token {token} should have been swept, got {other:?}"),
        }
    }

    /// Requirement: a broadcast must FAIL CLEANLY when the wallet is no longer in
    /// the manager, rather than silently proceeding to the network.
    ///
    /// The setup reproduces the in-flight-finalizer resurrection directly:
    /// register AFTER teardown has already swept, which is exactly what
    /// `core_wallet_signed_payment_finalize` used to do when the host removed the
    /// wallet during the signer await. Before the fix this token was fully
    /// actionable — `is_same_generation` passes (a removed generation matches
    /// itself), `last_processed_height` is `None` so the age guard is skipped,
    /// and `broadcast_payment_releasing_reservation` has no wallet-existence gate
    /// — so the payment went to the broadcaster.
    #[test]
    fn broadcasting_a_token_for_a_removed_wallet_is_refused_before_the_network() {
        // Shares the process-global registry with `wallet::destroy_tests`,
        // which asserts on `outstanding()` counts — serialize against it.
        let _registry = crate::core_wallet::signed_payment::registry_test_guard();

        runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("wallet present");
            let core = wallet.core().clone();

            remove_wallet_and_tear_down_generation(&manager, &wallet_id)
                .await
                .expect("remove succeeds");
            assert!(
                !core.is_current_generation().await,
                "the retained handle must observe its generation as gone"
            );

            let token = register_token(&core);

            match SIGNED_PAYMENT_REGISTRY.broadcast(token, &core).await {
                Err(SignedPaymentError::WalletRemoved(t)) if t == token => {}
                other => panic!(
                    "a token whose wallet was removed must be refused without a send, got {other:?}"
                ),
            }

            // Refusing still CONSUMES the token: the generation is gone, so there
            // is nothing to reconcile and nothing to retry.
            assert_token_is_gone(token, &core).await;
        });
    }

    /// Requirement: removal and the registry sweep are linearized with respect to
    /// broadcast. Run repeatedly to shake the interleaving.
    ///
    /// Both orderings are legal, so the assertion cannot simply be "the broadcast
    /// is refused":
    ///
    ///  * teardown first → the entry is swept and the broadcast is refused
    ///    (`StaleToken`), or the wallet is gone and it is refused
    ///    (`WalletRemoved`);
    ///  * broadcast first → it holds the shared gate, the wallet is genuinely
    ///    still live, the payment legitimately goes to the broadcaster, and the
    ///    teardown waits.
    ///
    /// What must be impossible is the combination the pre-fix gap allowed:
    /// reaching the broadcaster even though teardown had ALREADY completed. That
    /// is what the completion-order tickets pin down. Because the gate serializes
    /// the two, a broadcast that reached the broadcaster must have been holding
    /// the gate, so the teardown cannot have finished before it — i.e. the
    /// sender's ticket must precede the remover's. Without the gate the remover
    /// could finish first and the send still go out, which is exactly the
    /// `dashpay/platform#4185` finding.
    ///
    /// The PR suite runs a handful of iterations; the full shake runs in the
    /// nightly long-running job.
    #[test]
    fn a_broadcast_never_reaches_the_broadcaster_after_teardown_completed() {
        assert_broadcast_never_reaches_the_broadcaster_after_teardown_completed(5);
    }

    #[test]
    #[ignore] // Long-running: runs in nightly CI only
    fn a_broadcast_never_reaches_the_broadcaster_after_teardown_completed_full() {
        assert_broadcast_never_reaches_the_broadcaster_after_teardown_completed(25);
    }

    fn assert_broadcast_never_reaches_the_broadcaster_after_teardown_completed(iterations: usize) {
        // Shares the process-global registry with `wallet::destroy_tests`,
        // which asserts on `outstanding()` counts — serialize against it.
        let _registry = crate::core_wallet::signed_payment::registry_test_guard();

        for iteration in 0..iterations {
            runtime().block_on(async {
                let (manager, wallet_id) = test_platform_wallet_manager().await;
                let wallet = manager
                    .get_wallet(&wallet_id)
                    .await
                    .expect("wallet present");
                let core = wallet.core().clone();
                let token = register_token(&core);

                let barrier = Arc::new(tokio::sync::Barrier::new(2));
                // Monotonic tickets stamped the instant each operation returns,
                // giving a total order over the two completions.
                let ticket = Arc::new(AtomicUsize::new(0));

                let remover = {
                    let barrier = Arc::clone(&barrier);
                    let manager = Arc::clone(&manager);
                    let ticket = Arc::clone(&ticket);
                    tokio::spawn(async move {
                        barrier.wait().await;
                        let outcome =
                            remove_wallet_and_tear_down_generation(&manager, &wallet_id).await;
                        (outcome, ticket.fetch_add(1, Ordering::SeqCst))
                    })
                };
                let sender = {
                    let barrier = Arc::clone(&barrier);
                    let core = core.clone();
                    let ticket = Arc::clone(&ticket);
                    tokio::spawn(async move {
                        barrier.wait().await;
                        let outcome = SIGNED_PAYMENT_REGISTRY.broadcast(token, &core).await;
                        (outcome, ticket.fetch_add(1, Ordering::SeqCst))
                    })
                };

                let (removed, remover_ticket) = remover.await.expect("remover task");
                removed.expect("remove succeeds");
                let (sent, sender_ticket) = sender.await.expect("sender task");

                // `Ok` is unreachable in-test (the fixture's SPV client is not
                // started, so the broadcaster errors), but it is the same class
                // of outcome: the payment was handed to the network layer.
                let reached_broadcaster =
                    matches!(sent, Ok(_) | Err(SignedPaymentError::Broadcast(_)));
                if reached_broadcaster {
                    assert!(
                        sender_ticket < remover_ticket,
                        "iteration {iteration}: a payment reached the broadcaster even though \
                         wallet teardown had already completed — removal is not linearized with \
                         broadcast (got {sent:?})"
                    );
                } else {
                    // The only other legal outcomes are the two clean refusals.
                    assert!(
                        matches!(
                            sent,
                            Err(SignedPaymentError::StaleToken(_))
                                | Err(SignedPaymentError::WalletRemoved(_))
                        ),
                        "iteration {iteration}: unexpected outcome {sent:?}"
                    );
                }

                // Whichever way it went, nothing survives teardown.
                assert!(!core.is_current_generation().await);
                assert_token_is_gone(token, &core).await;
            });
        }
    }

    /// Requirement: teardown WAITS for an in-flight finalizer, so a late
    /// `register` cannot resurrect a token for a removed generation.
    ///
    /// Deterministic. The held shared guard stands in for
    /// `core_wallet_signed_payment_finalize` sitting between its liveness check
    /// and its synchronous `register`. Before the fix nothing connected those two
    /// operations: the teardown ran to completion — sweep included — while the
    /// finalizer was signing, and the token it then inserted was permanently
    /// outside any sweep.
    #[test]
    fn teardown_waits_for_an_in_flight_finalizer_and_then_sweeps_its_token() {
        // Shares the process-global registry with `wallet::destroy_tests`,
        // which asserts on `outstanding()` counts — serialize against it.
        let _registry = crate::core_wallet::signed_payment::registry_test_guard();

        runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("wallet present");
            let core = wallet.core().clone();

            // The finalizer enters THIS generation's gate (as the FFI does after
            // signing).
            let in_flight = core.generation_payment_guard().await;

            let teardown = {
                let manager = Arc::clone(&manager);
                tokio::spawn(async move {
                    remove_wallet_and_tear_down_generation(&manager, &wallet_id).await
                })
            };

            // Teardown must block on the exclusive side of the gate.
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                !teardown.is_finished(),
                "teardown must wait for the in-flight finalizer to leave the gate"
            );

            // Because teardown is still waiting, the finalizer's liveness check
            // sees a live wallet and its register is legitimate.
            assert!(
                core.is_current_generation().await,
                "the wallet must still be live while a finalizer holds the gate"
            );
            let token = register_token(&core);

            drop(in_flight);
            teardown
                .await
                .expect("teardown task")
                .expect("remove succeeds");

            // The teardown that was waiting sweeps the token the finalizer
            // inserted — the invariant the gate exists to restore.
            assert_token_is_gone(token, &core).await;
        });
    }

    // ---------------------------------------------------------------------
    // finalized-transaction-handle path (`dashpay/platform#4185` review).
    //
    // The registry-token path above was gated first; the finalized-handle path
    // (`core_wallet_tx_builder_finalize` → `CORE_SIGNED_TRANSACTION_STORAGE`
    // → `core_wallet_broadcast_signed_transaction`) reaches the SAME
    // broadcaster through a retained handle and was left ungated. Its
    // `is_same_generation` check compares two HANDLES, and a removed generation
    // matches itself, so two retained handles pushed a deleted wallet's
    // transaction onto the network.
    // ---------------------------------------------------------------------

    /// Publish a finalized-transaction handle for `core`'s generation, the
    /// way `core_wallet_tx_builder_finalize` does.
    fn publish_finalized_handle(
        core: &CoreWallet<platform_wallet::broadcaster::SpvBroadcaster>,
    ) -> Handle {
        crate::handle::CORE_SIGNED_TRANSACTION_STORAGE.insert(
            crate::core_wallet::FFICoreSignedTransaction {
                wallet: core.clone(),
                transaction: SignedCoreTransaction::new_for_test(
                    dummy_tx(),
                    0,
                    vec![AccountTypePreference::BIP44
                        .account_type(ChildIndex::ZERO)
                        .expect("single account")],
                    0,
                    None,
                    core.test_generation_marker(),
                ),
            },
        )
    }

    /// Requirement: a finalized handle whose wallet generation was removed must be
    /// refused BEFORE the network, exactly as the registry-token path is.
    ///
    /// Deterministic. The setup reproduces the late-finalizer publication
    /// directly: publish the handle AFTER teardown has already swept, which is
    /// what an ungated `core_wallet_tx_builder_finalize` does when the host
    /// removes the wallet during the signer await.
    ///
    /// Before the fix this handle was fully actionable — the caller handle and
    /// the embedded originating handle name the same removed generation, so
    /// `is_same_generation` passes, and `broadcast_finalized_transaction` goes
    /// straight to the broadcaster with no manager lookup at all — so the
    /// transaction went to the network.
    #[test]
    fn broadcasting_a_finalized_handle_for_a_removed_wallet_is_refused_before_the_network() {
        let _registry = crate::core_wallet::signed_payment::registry_test_guard();

        // The extern "C" entry points call `runtime().block_on` themselves, so
        // they must be invoked from OUTSIDE a runtime context — do the async
        // setup first, then call across the boundary.
        let core = runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("wallet present");
            let core = wallet.core().clone();

            remove_wallet_and_tear_down_generation(&manager, &wallet_id)
                .await
                .expect("remove succeeds");
            assert!(
                !core.is_current_generation().await,
                "the retained handle must observe its generation as gone"
            );
            core
        });

        let transaction_handle = publish_finalized_handle(&core);
        let core_handle = crate::handle::CORE_WALLET_STORAGE.insert(core.clone());

        let mut out_txid: *mut std::os::raw::c_char = std::ptr::null_mut();
        let result = unsafe {
            crate::core_wallet::core_wallet_broadcast_signed_transaction(
                core_handle,
                transaction_handle,
                &mut out_txid,
            )
        };

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::NotFound,
            "a finalized handle whose wallet was removed must be refused without a send"
        );
        assert_eq!(
            result.payment_delivery,
            crate::error::PlatformWalletFFIPaymentDelivery::Unknown,
            "the FFI's own refusal carries no wallet class"
        );
        assert!(!result.retryable);
        assert!(
            out_txid.is_null(),
            "no txid may be produced for a refused broadcast"
        );

        // Refusing still CONSUMES the handle: the generation is gone, so there is
        // nothing to reconcile and nothing to retry.
        assert!(
            crate::handle::CORE_SIGNED_TRANSACTION_STORAGE
                .remove(transaction_handle)
                .is_none(),
            "the refused finalized handle must have been consumed"
        );
    }

    /// Requirement: a teardown WAITS for an in-flight finalized-transaction operation on that
    /// generation, then sweeps its handle — so a finalized handle can never be published
    /// into an already-swept storage and outlive its wallet.
    ///
    /// Deterministic. The held shared guard stands in for
    /// `core_wallet_tx_builder_finalize` sitting between its liveness check and
    /// its insert, or `core_wallet_broadcast_signed_transaction` sitting
    /// between its liveness check and the send. Before the fix the finalized-handle path took no
    /// gate at all: the teardown ran to completion — sweep included — while the
    /// finalizer was signing, and the handle it then published was permanently
    /// outside any sweep and fully broadcastable.
    #[test]
    fn teardown_waits_for_an_in_flight_finalized_operation_and_then_sweeps_its_handle() {
        let _registry = crate::core_wallet::signed_payment::registry_test_guard();

        let (core, transaction_handle) = runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("wallet present");
            let core = wallet.core().clone();

            // The finalized-transaction operation enters this generation's gate (as the FFI does
            // after signing).
            let in_flight = core.generation_payment_guard().await;

            let teardown = {
                let manager = Arc::clone(&manager);
                tokio::spawn(async move {
                    remove_wallet_and_tear_down_generation(&manager, &wallet_id).await
                })
            };

            // Teardown must block on the exclusive side of the gate.
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                !teardown.is_finished(),
                "teardown must wait for the in-flight finalized-transaction operation to leave the gate"
            );

            // Because teardown is still waiting, the operation's liveness check
            // sees a live wallet and its publish is legitimate.
            assert!(
                core.is_current_generation().await,
                "the wallet must still be live while a finalized-transaction operation holds the gate"
            );
            let transaction_handle = publish_finalized_handle(&core);

            drop(in_flight);
            teardown
                .await
                .expect("teardown task")
                .expect("remove succeeds");

            assert!(!core.is_current_generation().await);
            (core, transaction_handle)
        });

        // The teardown that was waiting swept the handle the finalized-transaction operation
        // published — the invariant the gate exists to restore.
        assert!(
            crate::handle::CORE_SIGNED_TRANSACTION_STORAGE
                .remove(transaction_handle)
                .is_none(),
            "the in-flight finalized-transaction operation's handle must have been swept by teardown"
        );
        drop(core);
    }

    /// Requirement: the lifecycle gate belongs to shared wallet-generation state,
    /// so removal driven through the PUBLIC Rust API is excluded too — not just
    /// removal driven through this crate's FFI wrapper.
    ///
    /// Deterministic. The held shared guard stands in for any payment operation
    /// sitting between its liveness check and the action that check authorizes (a
    /// register, or a send). `PlatformWalletManager` is public and
    /// `SignedPaymentRegistry` is re-exported from `platform-wallet`, so a direct
    /// Rust embedder reaches `remove_wallet` without ever touching
    /// [`remove_wallet_and_tear_down_generation`]. While the gate lived on the
    /// FFI's process-global registry singleton, that path took the write side
    /// nowhere at all: removal ran straight through, and the payment then acted on
    /// a generation the manager had already dropped.
    #[test]
    fn public_remove_wallet_waits_for_an_in_flight_payment_on_that_generation() {
        let _registry = crate::core_wallet::signed_payment::registry_test_guard();

        runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("wallet present");
            let core = wallet.core().clone();

            // A payment operation on this generation is in flight.
            let in_flight = core.generation_payment_guard().await;

            let remover = {
                let manager = Arc::clone(&manager);
                tokio::spawn(async move { manager.remove_wallet(&wallet_id).await.map(|_| ()) })
            };

            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                !remover.is_finished(),
                "PlatformWalletManager::remove_wallet must wait for an in-flight payment on the \
                 generation it is removing — the public removal path takes no lifecycle exclusion"
            );

            // Because the removal is still waiting, the in-flight payment's
            // liveness check sees a live wallet and its action is legitimate.
            assert!(
                core.is_current_generation().await,
                "the wallet must still be live while a payment holds its generation gate"
            );

            drop(in_flight);
            remover
                .await
                .expect("remover task")
                .expect("remove succeeds");
            assert!(!core.is_current_generation().await);
        });
    }

    /// Requirement: the gate is scoped to ONE generation, so a slow payment on one
    /// wallet cannot stall an unrelated wallet's teardown.
    ///
    /// Deterministic, and the reason the gate could not stay on the FFI's
    /// process-global `SIGNED_PAYMENT_REGISTRY` singleton. A deferred broadcast
    /// holds the shared side across an SPV send — up to the broadcaster's timeout
    /// — and tokio's `RwLock` is write-preferring, so on one global lock that send
    /// blocked teardown, and every payment operation queued behind the waiting
    /// writer, for every unrelated wallet in the process.
    #[test]
    fn an_in_flight_payment_does_not_block_an_unrelated_wallets_teardown() {
        let _registry = crate::core_wallet::signed_payment::registry_test_guard();

        runtime().block_on(async {
            let (manager_a, wallet_id_a) = test_platform_wallet_manager().await;
            let (manager_b, wallet_id_b) = test_platform_wallet_manager().await;

            let core_a = manager_a
                .get_wallet(&wallet_id_a)
                .await
                .expect("wallet A present")
                .core()
                .clone();
            let core_b = manager_b
                .get_wallet(&wallet_id_b)
                .await
                .expect("wallet B present")
                .core()
                .clone();
            assert!(
                !core_a.is_same_generation(&core_b),
                "the fixture must produce two distinct generations"
            );

            // Wallet A has a payment in flight, holding A's gate.
            let in_flight_a = core_a.generation_payment_guard().await;

            // Wallet B's teardown must not care.
            let teardown_b = tokio::time::timeout(
                Duration::from_secs(5),
                remove_wallet_and_tear_down_generation(&manager_b, &wallet_id_b),
            )
            .await
            .expect(
                "an unrelated wallet's teardown must not wait on wallet A's in-flight payment — \
                 the lifecycle gate is not scoped to the wallet generation",
            );
            teardown_b.expect("remove B succeeds");

            // A is untouched and still live; B is gone.
            assert!(core_a.is_current_generation().await);
            assert!(!core_b.is_current_generation().await);

            drop(in_flight_a);
        });
    }
}

/// The exports that register wallets or restore their private payments
/// (wallet create, persistor load, shielded configure and bind) poll on the
/// `pw-ffi-bigstack` thread, never on the caller's: in an unoptimized build
/// that work does not fit a small host thread's stack
/// (dashpay/platform#6020). A persistence callback the polled future calls
/// inline runs on the polling thread, so the thread it reports is that one.
#[cfg(test)]
mod big_stack_polling_tests {
    use super::*;
    use crate::persistence::TrackedMasternodeFFI;
    use crate::test_fixtures::mock_manager_with;
    use crate::wallet::platform_wallet_destroy;
    use crate::wallet_restore_types::WalletRestoreEntryFFI;
    use platform_wallet::wallet_id_for_mnemonic;
    use rs_sdk_ffi::PASSPHRASE_RESOLVER_BUFFER_CAPACITY;
    use std::ffi::CString;
    use std::os::raw::c_char;
    use std::sync::{Arc, Mutex, PoisonError};

    const BIG_STACK_THREAD: &str = "pw-ffi-bigstack";
    const TEST_MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    /// The probed callbacks that ran, each with the name of its thread.
    #[derive(Default)]
    struct CallbackThreads(Mutex<Vec<(&'static str, Option<String>)>>);

    impl CallbackThreads {
        /// # Safety
        /// `context` must point at a live `CallbackThreads`: the reference
        /// the persister owns ([`probe_callbacks`]), or one its fixture
        /// still holds.
        unsafe fn record(context: *const c_void, callback: &'static str) {
            let threads = &*(context as *const CallbackThreads);
            threads
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((callback, std::thread::current().name().map(str::to_owned)));
        }

        fn take(&self) -> Vec<(&'static str, Option<String>)> {
            std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
        }
    }

    // Probed: the changeset a create stores, the tracked-masternode load a
    // persistor load runs and the snapshot load a shielded bind takes, all
    // called inline by the polled future. The wallet list a create or a
    // persistor load reads runs on a tokio blocking thread
    // (`run_blocking_load`) whichever thread polls, so only the binds
    // assert on it.
    unsafe extern "C" fn record_begin(context: *mut c_void, _wallet_id: *const u8) -> i32 {
        CallbackThreads::record(context, "changeset_begin");
        0
    }

    unsafe extern "C" fn record_load_tracked_masternodes(
        context: *mut c_void,
        _network: *const c_char,
        out_rows: *mut *const TrackedMasternodeFFI,
        out_count: *mut usize,
    ) -> i32 {
        CallbackThreads::record(context, "load_tracked_masternodes");
        *out_rows = std::ptr::null();
        *out_count = 0;
        0
    }

    unsafe extern "C" fn end(_context: *mut c_void, _wallet_id: *const u8, _success: bool) -> i32 {
        0
    }

    unsafe extern "C" fn record_load_wallet_list(
        context: *mut c_void,
        out_entries: *mut *const WalletRestoreEntryFFI,
        out_count: *mut usize,
    ) -> i32 {
        CallbackThreads::record(context, "load_wallet_list");
        *out_entries = std::ptr::null();
        *out_count = 0;
        0
    }

    unsafe extern "C" fn free_wallet_list(
        _context: *mut c_void,
        _entries: *const WalletRestoreEntryFFI,
        _count: usize,
    ) {
    }

    unsafe extern "C" fn free_tracked_masternodes(
        _context: *mut c_void,
        _rows: *const TrackedMasternodeFFI,
        _count: usize,
    ) {
    }

    /// Releases the reference to the `CallbackThreads` a persister owns.
    unsafe extern "C" fn release_threads(context: *mut c_void) {
        drop(Arc::from_raw(context as *const CallbackThreads));
    }

    /// The probed persistence callbacks, writing to `threads`. The persister
    /// built over them owns a reference to it, released with its last owner.
    fn probe_callbacks(threads: &Arc<CallbackThreads>) -> PersistenceCallbacks {
        PersistenceCallbacks {
            context: Arc::into_raw(Arc::clone(threads)) as *mut c_void,
            release_fn: Some(release_threads),
            on_changeset_begin_fn: Some(record_begin),
            on_changeset_end_fn: Some(end),
            on_load_wallet_list_fn: Some(record_load_wallet_list),
            on_load_wallet_list_free_fn: Some(free_wallet_list),
            ..Default::default()
        }
    }

    /// A manager whose persister records the thread of every probed callback
    /// in `threads`. Dropped, it destroys the wallet handles it was given
    /// and then the manager, on a failed assertion too.
    struct ProbedManager {
        handle: Handle,
        wallets: Vec<Handle>,
        threads: Arc<CallbackThreads>,
    }

    impl ProbedManager {
        fn new() -> Self {
            Self::over(PersistenceCapabilities::NONE, |callbacks| callbacks)
        }

        /// Over the probed callbacks as `extend` completes them (and the
        /// tracked-masternode load probe), declaring `capabilities`.
        fn over(
            capabilities: PersistenceCapabilities,
            extend: impl FnOnce(PersistenceCallbacks) -> PersistenceCallbacks,
        ) -> Self {
            let threads = Arc::new(CallbackThreads::default());
            let manager = mock_manager_with(
                FFIPersister::new_with_persistence_capabilities_and_extensions(
                    extend(probe_callbacks(&threads)),
                    capabilities,
                    PersistenceExtensionCallbacks {
                        load_tracked_masternodes: Some(record_load_tracked_masternodes),
                        load_tracked_masternodes_free: Some(free_tracked_masternodes),
                        ..Default::default()
                    },
                ),
            );
            Self {
                handle: PLATFORM_WALLET_MANAGER_STORAGE.insert(manager),
                wallets: Vec::new(),
                threads,
            }
        }

        /// Create the [`TEST_MNEMONIC`] wallet, returning its id.
        fn create_wallet(&mut self) -> [u8; 32] {
            let (result, wallet_handle, wallet_id) = unsafe { create_from_mnemonic(self.handle) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            self.wallets.push(wallet_handle);
            wallet_id
        }
    }

    impl Drop for ProbedManager {
        fn drop(&mut self) {
            for wallet in self.wallets.drain(..) {
                unsafe { platform_wallet_destroy(wallet) };
            }
            unsafe { platform_wallet_manager_destroy(self.handle) };
        }
    }

    /// `callback` ran during the call, every time on the big-stack thread.
    fn assert_polled_on_big_stack(seen: &[(&'static str, Option<String>)], callback: &str) {
        let threads: Vec<_> = seen
            .iter()
            .filter(|(name, _)| *name == callback)
            .map(|(_, thread)| thread.as_deref())
            .collect();
        assert!(
            !threads.is_empty(),
            "the call fired no `{callback}` callback; saw {seen:?}"
        );
        for thread in threads {
            assert_eq!(
                thread,
                Some(BIG_STACK_THREAD),
                "`{callback}` ran on {thread:?}, so the call was polled there rather than on \
                 the big-stack thread"
            );
        }
    }

    /// The result of creating a wallet from [`TEST_MNEMONIC`] through the
    /// export, with the wallet's handle and id.
    unsafe fn create_from_mnemonic(handle: Handle) -> (PlatformWalletFFIResult, Handle, [u8; 32]) {
        let mnemonic = CString::new(TEST_MNEMONIC).expect("no interior NUL");
        let mut wallet_handle: Handle = 0;
        let mut wallet_id = [0u8; 32];
        let result = platform_wallet_manager_create_wallet_from_mnemonic(
            handle,
            mnemonic.as_ptr(),
            FFINetwork::Testnet,
            1,
            &mut wallet_handle,
            &mut wallet_id,
        );
        (result, wallet_handle, wallet_id)
    }

    /// The result of creating a wallet from [`TEST_MNEMONIC`] and `passphrase`
    /// (`None` passes a null pointer) through the passphrase export, with the
    /// wallet's handle and id.
    unsafe fn create_from_mnemonic_with_passphrase(
        handle: Handle,
        passphrase: Option<&str>,
    ) -> (PlatformWalletFFIResult, Handle, [u8; 32]) {
        let mnemonic = CString::new(TEST_MNEMONIC).expect("no interior NUL");
        let passphrase = passphrase.map(|p| CString::new(p).expect("no interior NUL"));
        let mut wallet_handle: Handle = 0;
        let mut wallet_id = [0u8; 32];
        let result = platform_wallet_manager_create_wallet_from_mnemonic_with_passphrase(
            handle,
            mnemonic.as_ptr(),
            passphrase.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            FFINetwork::Testnet,
            1,
            false,
            0,
            &mut wallet_handle,
            &mut wallet_id,
        );
        (result, wallet_handle, wallet_id)
    }

    /// The id of the wallet the passphrase export creates in a manager of
    /// its own.
    fn wallet_id_created_with_passphrase(passphrase: Option<&str>) -> [u8; 32] {
        let mut manager = ProbedManager::new();
        let (result, wallet_handle, wallet_id) =
            unsafe { create_from_mnemonic_with_passphrase(manager.handle, passphrase) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        manager.wallets.push(wallet_handle);
        wallet_id
    }

    #[test]
    fn should_create_the_same_wallet_without_a_passphrase_as_the_export_without_one() {
        let without_passphrase = ProbedManager::new().create_wallet();
        assert_eq!(
            without_passphrase,
            wallet_id_for_mnemonic(TEST_MNEMONIC, "", Network::Testnet).expect("id")
        );
        assert_eq!(wallet_id_created_with_passphrase(None), without_passphrase);
        assert_eq!(
            wallet_id_created_with_passphrase(Some("")),
            without_passphrase
        );
    }

    #[test]
    fn should_create_the_wallet_of_the_mnemonic_and_its_passphrase() {
        let with_passphrase = wallet_id_created_with_passphrase(Some("TREZOR"));
        assert_eq!(
            with_passphrase,
            wallet_id_for_mnemonic(TEST_MNEMONIC, "TREZOR", Network::Testnet).expect("id")
        );
        assert_ne!(
            with_passphrase,
            wallet_id_for_mnemonic(TEST_MNEMONIC, "", Network::Testnet).expect("id")
        );
    }

    #[test]
    fn should_refuse_a_passphrase_no_resolver_could_return() {
        let manager = ProbedManager::new();
        let longest = "a".repeat(PASSPHRASE_RESOLVER_BUFFER_CAPACITY - 1);
        let too_long = "a".repeat(PASSPHRASE_RESOLVER_BUFFER_CAPACITY);

        let (result, wallet_handle, wallet_id) =
            unsafe { create_from_mnemonic_with_passphrase(manager.handle, Some(&too_long)) };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(wallet_handle, 0);
        assert_eq!(wallet_id, [0u8; 32]);

        assert_eq!(
            wallet_id_created_with_passphrase(Some(&longest)),
            wallet_id_for_mnemonic(TEST_MNEMONIC, &longest, Network::Testnet).expect("id")
        );
    }

    #[test]
    fn should_poll_the_mnemonic_wallet_create_on_the_big_stack_thread() {
        let mut manager = ProbedManager::new();
        manager.create_wallet();
        assert_polled_on_big_stack(&manager.threads.take(), "changeset_begin");
    }

    #[test]
    fn should_poll_the_seed_wallet_create_on_the_big_stack_thread() {
        let mut manager = ProbedManager::new();
        let seed = [42u8; 64];
        let mut wallet_handle: Handle = 0;
        let mut wallet_id = [0u8; 32];
        let result = unsafe {
            platform_wallet_manager_create_wallet_from_seed_with_birth_height(
                manager.handle,
                FFINetwork::Testnet,
                seed.as_ptr(),
                seed.len(),
                1,
                true,
                0,
                &mut wallet_handle,
                &mut wallet_id,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        manager.wallets.push(wallet_handle);
        assert_polled_on_big_stack(&manager.threads.take(), "changeset_begin");
    }

    #[test]
    fn should_poll_the_persistor_load_on_the_big_stack_thread() {
        let manager = ProbedManager::new();
        let result = unsafe { platform_wallet_manager_load_from_persistor(manager.handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_polled_on_big_stack(&manager.threads.take(), "load_tracked_masternodes");
    }

    #[cfg(feature = "shielded")]
    mod shielded {
        use super::*;
        use crate::shielded_persistence::ShieldedViewingKeyFFI;
        use crate::shielded_sync::{
            platform_wallet_manager_bind_shielded, platform_wallet_manager_configure_shielded,
        };
        use crate::test_fixtures::{noop_free_viewing_keys, noop_load_viewing_keys};
        use rs_sdk_ffi::{
            dash_sdk_mnemonic_resolver_create, dash_sdk_mnemonic_resolver_destroy,
            mnemonic_resolver_result, MnemonicResolverHandle,
        };
        use tempfile::TempDir;

        /// A caller's stack too small to poll a wallet create on in an
        /// unoptimized build (polled there, the create overflowed one of
        /// 384 KiB), and ample for a call that only waits for the big-stack
        /// thread.
        const SMALL_CALLER_STACK_BYTES: usize = 128 * 1024;

        unsafe extern "C" fn record_persist_viewing_keys(
            context: *mut c_void,
            _wallet_id: *const u8,
            _entries: *const ShieldedViewingKeyFFI,
            _count: usize,
        ) -> i32 {
            CallbackThreads::record(context, "persist_viewing_keys");
            0
        }

        /// Resolves [`TEST_MNEMONIC`], recording its thread in the
        /// `CallbackThreads` it is given as context.
        unsafe extern "C" fn record_resolve(
            context: *const c_void,
            _wallet_id: *const u8,
            out_buf: *mut c_char,
            out_capacity: usize,
            out_len: *mut usize,
        ) -> i32 {
            CallbackThreads::record(context, "resolve_mnemonic");
            let phrase = TEST_MNEMONIC.as_bytes();
            if phrase.len() + 1 > out_capacity {
                return mnemonic_resolver_result::BUFFER_TOO_SMALL;
            }
            std::ptr::copy_nonoverlapping(phrase.as_ptr() as *const c_char, out_buf, phrase.len());
            *out_buf.add(phrase.len()) = 0;
            *out_len = phrase.len();
            mnemonic_resolver_result::SUCCESS
        }

        unsafe extern "C" fn keep_resolver_context(_context: *mut c_void) {}

        /// A probed manager that keeps shielded viewing keys, with a
        /// directory for its shielded store. The manager is dropped first,
        /// which closes the store, and the directory after it.
        struct ShieldedFixture {
            manager: ProbedManager,
            dir: TempDir,
        }

        impl ShieldedFixture {
            fn new() -> Self {
                let manager = ProbedManager::over(
                    PersistenceCapabilities::ATOMIC_CHANGESETS
                        .union(PersistenceCapabilities::SHIELDED_VIEWING_KEYS),
                    |callbacks| PersistenceCallbacks {
                        on_persist_shielded_viewing_keys_fn: Some(record_persist_viewing_keys),
                        on_load_shielded_viewing_keys_fn: Some(noop_load_viewing_keys),
                        on_load_shielded_viewing_keys_free_fn: Some(noop_free_viewing_keys),
                        ..callbacks
                    },
                );
                Self {
                    manager,
                    dir: tempfile::tempdir().expect("a temporary directory"),
                }
            }

            /// Configure the shielded store in the fixture's directory.
            fn configure(&self) -> PlatformWalletFFIResultCode {
                let path = self.dir.path().join("shielded.sqlite");
                let path = CString::new(path.to_str().expect("utf-8 temp path")).expect("no NUL");
                unsafe {
                    platform_wallet_manager_configure_shielded(self.manager.handle, path.as_ptr())
                }
                .code
            }
        }

        /// `call` run on a thread of [`SMALL_CALLER_STACK_BYTES`].
        fn on_a_small_stack<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
            std::thread::Builder::new()
                .name("small-stack-caller".into())
                .stack_size(SMALL_CALLER_STACK_BYTES)
                .spawn(call)
                .expect("spawn the small-stack caller")
                .join()
                .expect("the small-stack caller returns")
        }

        /// The reported crash (dashpay/platform#6020): a mnemonic create with
        /// a shielded store configured, which restores the wallet's private
        /// payments, completes from a caller whose own stack could not hold
        /// it. Only the call's own frames run on the caller's stack.
        #[test]
        fn should_create_a_wallet_from_a_caller_thread_too_small_to_poll_it() {
            let mut fixture = ShieldedFixture::new();
            assert_eq!(fixture.configure(), PlatformWalletFFIResultCode::Success);

            let handle = fixture.manager.handle;
            let (created, wallet_handle) = on_a_small_stack(move || {
                let (result, wallet_handle, _) = unsafe { create_from_mnemonic(handle) };
                (result.code, wallet_handle)
            });
            assert_eq!(created, PlatformWalletFFIResultCode::Success);
            fixture.manager.wallets.push(wallet_handle);
        }

        /// Both binds of the export, the one from persisted viewing keys and
        /// the seed-backed fallback, poll on the big-stack thread; the
        /// mnemonic resolver between them still runs on the caller's.
        #[test]
        fn should_poll_both_shielded_binds_on_the_big_stack_thread() {
            let mut fixture = ShieldedFixture::new();
            let wallet_id = fixture.manager.create_wallet();
            assert_eq!(fixture.configure(), PlatformWalletFFIResultCode::Success);
            fixture.manager.threads.take();

            // The resolver borrows the record the fixture holds, and is
            // destroyed before the fixture.
            let resolver: *mut MnemonicResolverHandle = unsafe {
                dash_sdk_mnemonic_resolver_create(
                    Arc::as_ptr(&fixture.manager.threads) as *mut c_void,
                    record_resolve,
                    keep_resolver_context,
                )
            };
            let accounts = [0u32];
            let result = unsafe {
                platform_wallet_manager_bind_shielded(
                    fixture.manager.handle,
                    wallet_id.as_ptr(),
                    resolver,
                    accounts.as_ptr(),
                    accounts.len(),
                )
            };
            unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);

            // The resolver runs between the two binds, so a snapshot load
            // recorded before it is the bind from persisted viewing keys.
            let seen = fixture.manager.threads.take();
            let resolved_at = seen
                .iter()
                .position(|(name, _)| *name == "resolve_mnemonic")
                .expect("the bind fell back to the seed, so the resolver ran");
            assert_polled_on_big_stack(&seen[..resolved_at], "load_wallet_list");
            assert_polled_on_big_stack(&seen[resolved_at..], "persist_viewing_keys");
            assert_polled_on_big_stack(&seen, "load_wallet_list");
            let caller = std::thread::current().name().map(str::to_owned);
            let resolved_on: Vec<_> = seen
                .iter()
                .filter(|(name, _)| *name == "resolve_mnemonic")
                .map(|(_, thread)| thread.clone())
                .collect();
            assert_eq!(
                resolved_on,
                vec![caller],
                "the resolver must run once, on the caller"
            );
        }
    }
}
