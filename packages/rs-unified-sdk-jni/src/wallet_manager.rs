//! JNI bridge for the platform-wallet `PlatformWalletManager` lifecycle
//! and per-wallet accessors.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.WalletManagerNative`
//! and `NativeWalletEventBridge`, driven by
//! `org.dashfoundation.dashsdk.wallet.PlatformWalletManager`.
//!
//! ## What the manager takes at construction
//!
//! `platform_wallet_manager_create_with_sdk(...)`: the SDK handle, the
//! persistence vtable with its capabilities and extension, and the event
//! vtable with its extension. When the SDK's context provider takes quorum
//! keys from an SPV client, as the adaptive provider does, the manager
//! serves them from its own SPV client for as long as it lives, and only one
//! manager can serve an SDK. The mnemonic resolver and signer are
//! **SDK-level, per-call** handles
//! (see `mnemonic.rs` / `signer.rs`) — they are NOT wired into the
//! manager, matching `PlatformWalletManager.swift`, which holds only a
//! persistence handler + event handler.
//!
//! ## Context ownership
//!
//! Both vtables are built with a `release_fn`, so
//! `platform_wallet_manager_create` takes **ownership** of the boxed
//! contexts (persistence bridge + event bridge as JNI `GlobalRef`s):
//! the native manager keeps each box alive for exactly as long as any
//! worker can still fire a callback through it, and frees it — on
//! whatever thread the last reference drops on — via the vtable's
//! `release_fn` (`GlobalRef`'s own `Drop` re-attaches the thread to the
//! JVM). [`Java_..._nativeDestroy`] therefore only destroys the manager;
//! it never touches the context boxes, and a worker that straggles past
//! destroy keeps its bridge alive instead of dereferencing a freed
//! `GlobalRef`. The create-failure path is the one place this JNI layer
//! still frees the boxes itself, because a failed create never took
//! ownership.
//!
//! ## Result convention
//!
//! platform-wallet-ffi returns [`PlatformWalletFFIResult`] (its own error
//! enum), not `rs-sdk-ffi`'s `DashSDKResult`. The shared
//! [`crate::support::take_pwffi_error`] maps a non-`Success` code to a
//! thrown `DashSDKException` (namespaced by
//! [`crate::support::PWFFI_CODE_OFFSET`]) and frees the result's message,
//! mirroring `results::take_error`.

#![allow(clippy::missing_safety_doc)]

use crate::credits::parse_credit_rows;
use crate::destinations::{
    credit_destinations, decode_rows, encode_destination_funding_rows, funding_destinations,
    parse_destination_credit_rows, parse_destination_funding_rows, DestinationFundingRow,
};
use crate::dpns_marketplace::read_id32 as read_named_id32;
use crate::events::{build_event_extension, build_event_vtable, KotlinEventCtx};
use crate::pending_operation_store::{release_unused, store_callbacks};
use crate::persistence::{
    build_extension, build_vtable, restrict_account_writers, restrict_payment_writer,
    slice_or_empty, KotlinPersistenceCtx,
};
use crate::platform_address_amounts::with_address_wallet;
use crate::support::{
    guard, long_array, paid_byte_array, paid_jstring, read_jcstring, read_jcstring_zeroizing,
    read_jstring, take_pwffi_error, throw_handback_failure, throw_pwffi_result,
    throw_sdk_exception, JCStringError, JVM,
};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{
    jboolean, jbyteArray, jdoubleArray, jint, jlong, jlongArray, jobject, jstring, JNI_FALSE,
    JNI_TRUE,
};
use jni::JNIEnv;
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::event_handler::{EventHandlerCallbacks, EventHandlerCallbacksExtension};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_withdrawal::{
    platform_wallet_manager_withdrawal_payout, WithdrawalPayoutFFI,
};
use platform_wallet_ffi::manager::{
    effective_persistence_capabilities, PlatformWalletManagerOptionsFFI,
};
use platform_wallet_ffi::persistence::{
    PersistenceCallbacks, PersistenceCallbacksExtension, PersistenceCapabilitiesFFI,
};
use platform_wallet_ffi::types::IdentifierArray;
use platform_wallet_ffi::PendingOperationStoreCallbacksFFI;
use std::ffi::{c_void, CStr};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

#[cfg(feature = "shielded")]
use rs_sdk_ffi::MnemonicResolverHandle;
use rs_sdk_ffi::{FFINetwork, SDKHandle};

// ── Manager bundle ────────────────────────────────────────────────────

/// Owns the native manager handle. The persistence/event context boxes
/// are owned by the native manager itself (their vtables carry a
/// `release_fn`), so the bundle no longer tracks them. Boxed and
/// returned to Kotlin as a single `jlong`; freed by
/// [`Java_..._nativeDestroy`].
struct ManagerBundle {
    manager_handle: Handle,
}

// ── Exports: lifecycle ────────────────────────────────────────────────

/// Create a `PlatformWalletManager`.
///
/// `sdk_handle` is the `SDKHandle` jlong from `SdkNative.createTrusted` or
/// `SdkNative.createAdaptive`, borrowed only for this call. A manager on an
/// adaptive SDK serves it the quorum keys of its own SPV client; a second
/// manager on that SDK, while the first lives, is refused.
/// `persistence_bridge` / `event_bridge` are the Kotlin
/// `NativePersistenceBridge` / `NativeWalletEventBridge` objects, held as
/// `GlobalRef`s for the manager's lifetime.
/// `pending_operation_store` is the Kotlin `NativePendingOperationStoreBridge`
/// the manager keeps pending operations in, or null to keep them in memory.
/// Its reference is the wallet's from the moment the wallet is called: this
/// layer releases it only when it fails before that call.
///
/// Returns a boxed [`ManagerBundle`] pointer as jlong (0 on failure,
/// after throwing).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_nativeCreate(
    mut env: JNIEnv,
    _class: JClass,
    sdk_handle: jlong,
    persistence_bridge: JObject,
    event_bridge: JObject,
    pending_operation_store: JObject,
) -> jlong {
    guard(&mut env, 0, |env| {
        if sdk_handle == 0 {
            throw_sdk_exception(env, 1, "SDK handle is 0");
            return 0;
        }
        let store = if pending_operation_store.is_null() {
            None
        } else {
            let Some(store) = store_callbacks(env, &pending_operation_store) else {
                throw_sdk_exception(env, 99, "NewGlobalRef(pending operation store) failed");
                return 0;
            };
            Some(store)
        };
        // Until the wallet is called, a failure below releases the store's
        // context here.
        let release_store = |store: &Option<PendingOperationStoreCallbacksFFI>| {
            if let Some(store) = store {
                // SAFETY: the table came from `store_callbacks` and has not
                // been passed to the wallet.
                unsafe { release_unused(store) };
            }
        };
        let Some(BridgePersistence {
            context: persistence_ctx,
            callbacks: persistence,
            extension: persistence_extension,
            declared: persistence_capabilities,
        }) = bridge_persistence(env, &persistence_bridge)
        else {
            release_store(&store);
            return 0;
        };

        // Box the event context.
        let event_global = match env.new_global_ref(&event_bridge) {
            Ok(g) => g,
            Err(_) => {
                // Reclaim the persistence box we just leaked.
                unsafe { drop(Box::from_raw(persistence_ctx)) };
                release_store(&store);
                throw_sdk_exception(env, 99, "NewGlobalRef(event bridge) failed");
                return 0;
            }
        };
        let event_ctx = Box::into_raw(Box::new(KotlinEventCtx::new(event_global)));
        let mut event_callbacks: EventHandlerCallbacks =
            build_event_vtable(event_ctx as *mut c_void);
        let event_extension: EventHandlerCallbacksExtension = build_event_extension();

        let options = PlatformWalletManagerOptionsFFI {
            pending_operation_store: store
                .as_ref()
                .map_or(ptr::null(), |store| store as *const _),
            ..PlatformWalletManagerOptionsFFI::default()
        };
        let mut manager_handle: Handle = 0;
        // SAFETY: Kotlin keeps `sdk_handle` alive for the duration of this
        // call; the manager clones the Sdk it holds and reads the vtables and
        // the options by value. The SDK's SPV slot is claimed before the
        // persistence and event contexts are taken, so every failure leaves
        // those two to the reclaim below.
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_create_with_sdk_and_options(
                sdk_handle as *mut SDKHandle,
                &persistence as *const PersistenceCallbacks,
                &mut event_callbacks as *const EventHandlerCallbacks,
                &persistence_capabilities as *const PersistenceCapabilitiesFFI,
                &persistence_extension,
                &event_extension,
                &options,
                &mut manager_handle as *mut Handle,
            )
        };
        if take_pwffi_error(env, result) {
            // Manager was not created, so it never took ownership of the
            // persistence and event context boxes — reclaim them here (the
            // only place this JNI layer frees them; every success path
            // leaves that to the native manager's `release_fn`). The store's
            // context is not reclaimed: the wallet read a complete table, so
            // it has released the context already.
            unsafe {
                drop(Box::from_raw(persistence_ctx));
                drop(Box::from_raw(event_ctx));
            }
            return 0;
        }

        let bundle = Box::new(ManagerBundle { manager_handle });
        Box::into_raw(bundle) as jlong
    })
}

/// `WalletManagerNative.nativeEffectivePersistenceCapabilityBits`: the
/// persistence capabilities a manager created with `persistence_bridge`
/// would attest, without creating one. The declaration, the vtable, the
/// account-writer restriction and the extension (with its `bridge_overrides`
/// probes) are built exactly as `nativeCreate` builds them, so an
/// instrumented test can check which bridge overrides keep a capability.
/// Throws and returns 0 when the declaration cannot be read.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_nativeEffectivePersistenceCapabilityBits(
    mut env: JNIEnv,
    _class: JClass,
    persistence_bridge: JObject,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(BridgePersistence {
            callbacks,
            extension,
            declared,
            ..
        }) = bridge_persistence(env, &persistence_bridge)
        else {
            return 0;
        };
        // SAFETY: `extension` is a live, fully sized extension; the vtable's
        // `release_fn` frees the context before this returns.
        let effective =
            unsafe { effective_persistence_capabilities(callbacks, &declared, &extension) };
        effective.bits() as jlong
    })
}

/// The persistence a manager is created with from a Kotlin
/// `NativePersistenceBridge`: the bridge's declared capabilities, a vtable
/// over a boxed context holding a global reference to it (with the account
/// and payment writers it does not override removed), and the extension its overrides
/// wire. `nativeCreate` creates its manager from it and
/// `nativeEffectivePersistenceCapabilityBits` asks what that manager would
/// attest, so the two cannot drift apart.
pub(crate) struct BridgePersistence {
    /// The boxed context the vtable points at. Its `release_fn` frees it
    /// once a manager (or `effective_persistence_capabilities`) takes the
    /// vtable; a caller that hands it to neither frees it.
    pub(crate) context: *mut KotlinPersistenceCtx,
    pub(crate) callbacks: PersistenceCallbacks,
    pub(crate) extension: PersistenceCallbacksExtension,
    pub(crate) declared: PersistenceCapabilitiesFFI,
}

/// Build [`BridgePersistence`] for `persistence_bridge`. The backend's
/// explicit semantic attestation is read before any trampoline is installed:
/// `NativePersistenceBridge` defaults both methods to zero, so a no-op
/// subclass stays fail-closed even though JNI wires a structurally complete
/// callback table. Throws and returns `None` when the declaration cannot be
/// read or the global reference made.
pub(crate) fn bridge_persistence(
    env: &mut JNIEnv,
    persistence_bridge: &JObject,
) -> Option<BridgePersistence> {
    let version = match env
        .call_method(
            persistence_bridge,
            "persistenceCapabilitiesVersion",
            "()I",
            &[],
        )
        .and_then(|value| value.i())
    {
        Ok(value) => value as u32,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 99, "reading persistence capability version failed");
            return None;
        }
    };
    let bits = match env
        .call_method(
            persistence_bridge,
            "persistenceCapabilitiesBits",
            "()J",
            &[],
        )
        .and_then(|value| value.j())
    {
        Ok(value) => value as u64,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 99, "reading persistence capability mask failed");
            return None;
        }
    };
    let global = match env.new_global_ref(persistence_bridge) {
        Ok(global) => global,
        Err(_) => {
            throw_sdk_exception(env, 99, "NewGlobalRef(persistence bridge) failed");
            return None;
        }
    };
    let context = Box::into_raw(Box::new(KotlinPersistenceCtx::new(global)));
    let mut callbacks: PersistenceCallbacks = build_vtable(context as *mut c_void);
    restrict_account_writers(env, persistence_bridge, &mut callbacks);
    restrict_payment_writer(env, persistence_bridge, &mut callbacks);
    let extension = build_extension(env, persistence_bridge);
    Some(BridgePersistence {
        context,
        callbacks,
        extension,
        declared: PersistenceCapabilitiesFFI {
            version,
            reserved: 0,
            bits,
        },
    })
}

/// The raw manager `Handle` for a bundle, as jlong (for the FFI sync /
/// wallet-accessor calls). 0 if the bundle pointer is 0.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_nativeManagerHandle(
    mut env: JNIEnv,
    _class: JClass,
    bundle: jlong,
) -> jlong {
    guard(&mut env, 0, |_| {
        if bundle == 0 {
            return 0;
        }
        // SAFETY: bundle is a live ManagerBundle pointer from nativeCreate.
        let b = unsafe { &*(bundle as *const ManagerBundle) };
        b.manager_handle as jlong
    })
}

/// Effective persistence capability contract exposed for managed-language
/// initialization diagnostics. Unknown/invalid bundles return zero after the
/// standard JNI error mapping.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_nativePersistenceCapabilitiesVersion(
    mut env: JNIEnv,
    _class: JClass,
    bundle: jlong,
) -> jint {
    guard(&mut env, 0, |env| {
        if bundle == 0 {
            throw_sdk_exception(env, 1, "manager bundle is 0");
            return 0;
        }
        let b = unsafe { &*(bundle as *const ManagerBundle) };
        let mut capabilities = PersistenceCapabilitiesFFI {
            version: 0,
            reserved: 0,
            bits: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_persistence_capabilities(
                b.manager_handle,
                &mut capabilities,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        capabilities.version as jint
    })
}

#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_nativePersistenceCapabilitiesBits(
    mut env: JNIEnv,
    _class: JClass,
    bundle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        if bundle == 0 {
            throw_sdk_exception(env, 1, "manager bundle is 0");
            return 0;
        }
        let b = unsafe { &*(bundle as *const ManagerBundle) };
        let mut capabilities = PersistenceCapabilitiesFFI {
            version: 0,
            reserved: 0,
            bits: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_persistence_capabilities(
                b.manager_handle,
                &mut capabilities,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        capabilities.bits as jlong
    })
}

/// Destroy a manager bundle: shut down the native manager (bounded
/// quiesce + join of every callback-firing task). The persistence/event
/// context boxes are owned by the native manager, which frees them via
/// each vtable's `release_fn` once its last worker reference drops — at
/// destroy for a clean shutdown, or when a straggling worker finally
/// exits otherwise. Either way this layer has nothing to free and
/// nothing to deliberately leak. Safe on 0. Idempotent is the caller's
/// responsibility (Kotlin's `AtomicLong` handle guard calls this exactly
/// once).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_nativeDestroy(
    mut env: JNIEnv,
    _class: JClass,
    bundle: jlong,
) {
    guard(&mut env, (), |_| {
        if bundle == 0 {
            return;
        }
        // SAFETY: bundle is a live ManagerBundle pointer from nativeCreate,
        // consumed exactly once here.
        let b = unsafe { Box::from_raw(bundle as *mut ManagerBundle) };
        let mut result =
            unsafe { platform_wallet_ffi::platform_wallet_manager_destroy(b.manager_handle) };
        if result.code != PlatformWalletFFIResultCode::Success {
            log::error!("manager destroy failed with code {:?}", result.code);
        }
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    })
}

// ── Exports: wallet creation / restore ────────────────────────────────

/// Shared body for the three create-from-mnemonic JNI exports. Always routes
/// through the platform-wallet `_with_passphrase` FFI. `passphrase` is the
/// wallet's BIP-39 passphrase, `None` for the two exports without one (Rust
/// treats null and empty alike: the wallet of the phrase alone). `(false, 0)` maps
/// to `None` (birth height resolved from SPV's confirmed header tip — the
/// fresh-wallet default, identical to the legacy no-override entry point),
/// `(true, h)` pins the SPV compact-filter scan start to height `h`
/// (imported/restored mnemonics pass `0` for a full historical scan).
/// The 32-byte wallet id is written into the caller-allocated
/// `out_wallet_id`; the created `PlatformWallet` handle is written into
/// `out_wallet_handle[0]`. `createDefaultAccounts` maps to account
/// options 1 (Default) / 0 (None).
// The arg list mirrors the platform-wallet `_with_passphrase` FFI surface
// (handle + phrase + passphrase + network + account options + the birth-height override
// pair + the wallet-id/handle out-params); grouping them into a struct would
// only add indirection over a 1:1 FFI passthrough.
#[allow(clippy::too_many_arguments)]
fn create_wallet_from_mnemonic_impl(
    env: &mut JNIEnv,
    manager_handle: jlong,
    mnemonic: &JString,
    passphrase: Option<&JString>,
    network: jni::sys::jint,
    create_default_accounts: jboolean,
    has_birth_height_override: bool,
    birth_height_override: u32,
    out_wallet_handle: &jni::objects::JLongArray,
    out_wallet_id: &jni::objects::JByteArray,
) {
    // Validate BOTH caller-allocated out-buffers BEFORE the native create.
    // Creation synchronously commits wallet metadata, accounts and address
    // pools through the persistence callbacks, and
    // `platform_wallet_manager_remove_wallet` only unregisters — it fires
    // NO persistence-deletion callback — so nothing fallible may sit
    // between a successful create and the handle/id reaching Kotlin. With
    // the bounds checked here, the post-create region writes below cannot
    // fail (they allocate nothing).
    if out_wallet_handle.is_null()
        || env
            .get_array_length(out_wallet_handle)
            .map_or(true, |len| len < 1)
    {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 1, "outWalletHandle must be a non-null long[1]");
        return;
    }
    if out_wallet_id.is_null()
        || env
            .get_array_length(out_wallet_id)
            .map_or(true, |len| len != 32)
    {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 1, "outWalletId must be a non-null byte[32]");
        return;
    }
    // The phrase stays in this one zeroizing, NUL-terminated buffer until
    // the create call returns: no `String` or `CString` copy is left behind.
    let c_phrase = match read_jcstring_zeroizing(env, mnemonic) {
        Ok(c) => c,
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, "mnemonic contained an interior NUL");
            return;
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("mnemonic {e}"));
            return;
        }
    };
    // The passphrase gets the phrase's discipline: one zeroizing,
    // NUL-terminated buffer, refused with an interior NUL (the C string
    // would end there and create another wallet).
    let c_passphrase = match passphrase.filter(|p| !p.is_null()) {
        None => None,
        Some(passphrase) => match read_jcstring_zeroizing(env, passphrase) {
            Ok(c) => Some(c),
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "passphrase contained an interior NUL");
                return;
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("passphrase {e}"));
                return;
            }
        },
    };
    let account_options: u32 = if create_default_accounts == JNI_TRUE {
        1
    } else {
        0
    };
    let mut wallet_handle: Handle = 0;
    let mut wallet_id = [0u8; 32];
    let result = unsafe {
        platform_wallet_ffi::platform_wallet_manager_create_wallet_from_mnemonic_with_passphrase(
            manager_handle as Handle,
            c_phrase.as_ptr().cast::<c_char>(),
            c_passphrase
                .as_ref()
                .map_or(ptr::null(), |p| p.as_ptr().cast::<c_char>()),
            ffi_network(network),
            account_options,
            has_birth_height_override,
            birth_height_override,
            &mut wallet_handle as *mut Handle,
            &mut wallet_id as *mut [u8; 32],
        )
    };
    if take_pwffi_error(env, result) {
        return;
    }
    // Publish the handle + id into the pre-validated caller buffers.
    let one = [wallet_handle as jlong];
    let id_bytes = wallet_id.map(|b| b as jni::sys::jbyte);
    let published = env
        .set_long_array_region(out_wallet_handle, 0, &one)
        .and_then(|_| env.set_byte_array_region(out_wallet_id, 0, &id_bytes));
    if published.is_err() {
        // Unreachable after the up-front bounds validation (region writes
        // on validated arrays don't allocate and can't go out of bounds);
        // kept as a defensive backstop. NOTE the limits: remove_wallet
        // only unregisters the in-memory registration — rows the create
        // committed through the persistence callbacks may survive, and
        // Kotlin (which never received the id) cannot clean them either.
        unsafe {
            let _ = platform_wallet_ffi::platform_wallet_manager_remove_wallet(
                manager_handle as Handle,
                &wallet_id as *const [u8; 32],
            );
            platform_wallet_ffi::platform_wallet_destroy(wallet_handle as Handle);
        }
        let _ = env.exception_clear();
        throw_sdk_exception(
            env,
            1,
            "failed to publish the wallet handle/id into the caller buffers",
        );
    }
}

/// Create a wallet from a BIP39 mnemonic (fresh-wallet default: birth
/// height resolved from SPV's confirmed header tip). The 32-byte wallet id
/// is written into the caller-allocated `out_wallet_id` (`byte[32]`); the
/// created `PlatformWallet` handle is written into `out_wallet_handle[0]`.
/// Both buffers are validated BEFORE the native create so no fallible JNI
/// work follows the persistence commit. `createDefaultAccounts` maps to
/// account options 1 (Default) / 0 (None).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_createWalletFromMnemonic(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    mnemonic: JString,
    network: jni::sys::jint,
    create_default_accounts: jboolean,
    out_wallet_handle: jni::objects::JLongArray,
    out_wallet_id: jni::objects::JByteArray,
) {
    guard(&mut env, (), |env| {
        create_wallet_from_mnemonic_impl(
            env,
            manager_handle,
            &mnemonic,
            None,
            network,
            create_default_accounts,
            false,
            0,
            &out_wallet_handle,
            &out_wallet_id,
        )
    })
}

/// Create a wallet from a BIP39 mnemonic with an explicit SPV birth-height
/// override. `hasBirthHeightOverride == false` behaves exactly like
/// [`Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_createWalletFromMnemonic`]
/// (birth height from the confirmed header tip); `true` pins the
/// compact-filter scan start to `birthHeightOverride` — an imported /
/// restored mnemonic passes `0` for a full historical scan so Core funds
/// and payments received before this device registered the wallet are seen.
/// Mirror of Swift `PlatformWalletManager.createWallet(..., birthHeight:)`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_createWalletFromMnemonicWithBirthHeight(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    mnemonic: JString,
    network: jni::sys::jint,
    create_default_accounts: jboolean,
    has_birth_height_override: jboolean,
    birth_height_override: jni::sys::jint,
    out_wallet_handle: jni::objects::JLongArray,
    out_wallet_id: jni::objects::JByteArray,
) {
    guard(&mut env, (), |env| {
        create_wallet_from_mnemonic_impl(
            env,
            manager_handle,
            &mnemonic,
            None,
            network,
            create_default_accounts,
            has_birth_height_override == JNI_TRUE,
            birth_height_override as u32,
            &out_wallet_handle,
            &out_wallet_id,
        )
    })
}

/// [`Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_createWalletFromMnemonicWithBirthHeight`]
/// with the wallet's BIP-39 passphrase (the "25th word"), taken as typed:
/// `platform_wallet_manager_create_wallet_from_mnemonic_with_passphrase`.
/// A null or empty `passphrase` creates the wallet of the phrase alone; any
/// other value creates a different wallet with a different id. Rust does not
/// keep the passphrase (Kotlin stores it beside the phrase) and refuses one
/// of 1024 UTF-8 bytes or more. Mirror of Swift
/// `PlatformWalletManager.createWallet(mnemonic:passphrase:...)`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_createWalletFromMnemonicWithPassphrase(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    mnemonic: JString,
    passphrase: JString,
    network: jni::sys::jint,
    create_default_accounts: jboolean,
    has_birth_height_override: jboolean,
    birth_height_override: jni::sys::jint,
    out_wallet_handle: jni::objects::JLongArray,
    out_wallet_id: jni::objects::JByteArray,
) {
    guard(&mut env, (), |env| {
        create_wallet_from_mnemonic_impl(
            env,
            manager_handle,
            &mnemonic,
            Some(&passphrase),
            network,
            create_default_accounts,
            has_birth_height_override == JNI_TRUE,
            birth_height_override as u32,
            &out_wallet_handle,
            &out_wallet_id,
        )
    })
}

/// Rehydrate the manager from its persister. Fires the Kotlin
/// `onLoadWalletList` callback; reconstructs each persisted wallet as
/// watch-only. Does not produce wallet handles — the caller follows up
/// with [`getWallet`] per known id.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_loadFromPersistor(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_load_from_persistor(
                manager_handle as Handle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Get a `PlatformWallet` handle (jlong) for a wallet registered in the
/// manager. Throws `NotFound` if the wallet is not held. `wallet_id` must
/// be 32 bytes.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_getWallet(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(id) = read_id32(env, &wallet_id) else {
            return 0;
        };
        let mut wallet_handle: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_get_wallet(
                manager_handle as Handle,
                &id as *const [u8; 32],
                &mut wallet_handle as *mut Handle,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        wallet_handle as jlong
    })
}

/// Remove one wallet from the manager. Idempotent on missing wallets.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_removeWallet(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) {
    guard(&mut env, (), |env| {
        let Some(id) = read_id32(env, &wallet_id) else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_remove_wallet(
                manager_handle as Handle,
                &id as *const [u8; 32],
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

// ── Exports: per-wallet accessors ─────────────────────────────────────

/// Lock-free balance of a `PlatformWallet` handle as a
/// `long[4]` = {confirmed, unconfirmed, immature, locked}.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletGetBalance(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jni::sys::jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut confirmed: u64 = 0;
        let mut unconfirmed: u64 = 0;
        let mut immature: u64 = 0;
        let mut locked: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_balance(
                wallet_handle as Handle,
                &mut confirmed as *mut u64,
                &mut unconfirmed as *mut u64,
                &mut immature as *mut u64,
                &mut locked as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let out = [
            confirmed as jlong,
            unconfirmed as jlong,
            immature as jlong,
            locked as jlong,
        ];
        let Ok(arr) = env.new_long_array(4) else {
            return ptr::null_mut();
        };
        if env.set_long_array_region(&arr, 0, &out).is_err() {
            return ptr::null_mut();
        }
        arr.into_raw()
    })
}

/// `core_wallet_set_gap_limit` — widen an account's address-pool gap
/// limit, generating the addresses the wider limit now requires (capped
/// Rust-side at `MAX_GAP_LIMIT`). The window a compact-filter scan watches
/// is `last used index + gap`, so this is the host's lever for wallets
/// whose usage frontier moved OUTSIDE the SDK's view (another client on
/// the same seed — dashj during the migration — spending past the default
/// window; observed in the field as change addresses the SDK refused to
/// recognise). `account_type`: 0 BIP44, 1 BIP32, 2 CoinJoin
/// (3 AllSpendable is rejected — gap limits are per-account).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletSetGapLimit(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_type: jni::sys::jint,
    account_index: jni::sys::jint,
    gap_limit: jni::sys::jint,
) {
    guard(&mut env, (), |env| {
        // A gap limit belongs to ONE account's address pools; the
        // AllSpendable aggregate (3) has no pool of its own, so reject it
        // here rather than letting the per-account FFI fail opaquely.
        let account_type = match core_account_type(account_type) {
            Some(platform_wallet_ffi::CoreAccountTypeFFI::AllSpendable) | None => {
                throw_sdk_exception(
                    env,
                    1,
                    "accountType must be a concrete account (0=BIP44, 1=BIP32, 2=CoinJoin)",
                );
                return;
            }
            Some(concrete) => concrete,
        };
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return;
        }
        if gap_limit <= 0 {
            throw_sdk_exception(env, 1, "gapLimit must be positive");
            return;
        }
        let result = unsafe {
            platform_wallet_ffi::core_wallet_set_gap_limit(
                wallet_handle as Handle,
                account_type,
                account_index as u32,
                gap_limit as u32,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

// ── Core transaction builder (1:1 over `core_wallet_tx_builder_*`) ─────
//
// The base refactor replaced the one-shot `core_wallet_send_to_addresses`
// with a step-by-step builder (`transaction_builder.rs`) + separate broadcast
// entry points. Per `packages/kotlin-sdk/CLAUDE.md`, each builder step is
// exported as its OWN thin JNI trampoline (one export = one FFI call, no
// composite stitching); the Kotlin `CoreTransactionBuilder` class orchestrates
// the sequence, mirroring the Swift `CoreTransactionBuilder` + the
// `.coreToCore` flow in `SendViewModel.swift`.
//
// The `*mut FFITransactionBuilder` from [coreTxBuilderNew] crosses as a
// `jlong`. It has PRIVATE fields (the FFI crate is an rlib dependency, so
// cbindgen's C-side field visibility does not apply here); we never
// read/construct its fields — it stays an opaque handle, matching the
// discipline the rest of this module uses.

/// `core_wallet_tx_builder_new` — create a builder for `network`
/// (`Network.ffiValue`: 0 Mainnet, 1 Testnet, 2 Devnet, 3 Regtest). Returns
/// the `*mut FFITransactionBuilder` as a `jlong` (0 after throwing). Free
/// with [coreTxBuilderDestroy], or the consuming finalizers
/// [coreTxBuilderFinalize] / [coreWalletFinalizeSignedPayment].
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderNew(
    mut env: JNIEnv,
    _class: JClass,
    network: jni::sys::jint,
) -> jlong {
    guard(&mut env, 0, |env| {
        // SAFETY: the returned pointer is owned by the caller (Kotlin), which
        // frees it via destroy or build_signed exactly once.
        let builder =
            unsafe { platform_wallet_ffi::core_wallet_tx_builder_new(ffi_network(network)) };
        if builder.is_null() {
            throw_sdk_exception(env, 1, "core_wallet_tx_builder_new returned NULL");
            return 0;
        }
        builder as jlong
    })
}

/// `core_wallet_tx_builder_add_output` — append a recipient output. The
/// address is network-checked Rust-side against the builder's network.
/// Rejects a non-positive `amount` at the boundary (a negative jlong would
/// otherwise bit-cast to a huge u64).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderAddOutput(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
    address: JString,
    amount: jlong,
) {
    guard(&mut env, (), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle is 0");
            return;
        }
        // Negative only. A ZERO output is legitimate for a drain
        // (SelectionStrategy::All): the engine overwrites the destination
        // output with (total inputs - fee), so the caller supplies no amount.
        // Rejecting it here made "send my whole balance" inexpressible and
        // forced callers to invent a placeholder the engine then discarded.
        // The positive-amount rule still holds for every other build — it is
        // enforced one layer up in `ManagedPlatformWallet.buildSignedPayment`,
        // which knows whether the caller is draining; this boundary does not,
        // so it must not duplicate a check it cannot qualify. A negative
        // jlong would bit-cast to a huge u64, so that stays refused here.
        if amount < 0 {
            throw_sdk_exception(env, 1, "amount must not be negative");
            return;
        }
        let Some(address_c) = read_cstring_required(env, &address, "address") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_add_output(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
                address_c.as_ptr(),
                amount as u64,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `core_wallet_tx_builder_add_op_return` — append a zero-value OP_RETURN
/// output carrying `data` (a MAYACHAIN-style deposit memo). The FFI rejects
/// a payload over the 80-byte standardness limit BEFORE consuming the
/// builder's state, so a refused memo leaves outputs/options intact.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderAddOpReturn(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
    data: JByteArray,
) {
    guard(&mut env, (), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle is 0");
            return;
        }
        let bytes = match env.convert_byte_array(&data) {
            Ok(b) => b,
            Err(_) => {
                throw_sdk_exception(env, 1, "data must be a byte[]");
                return;
            }
        };
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_add_op_return(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
                bytes.as_ptr(),
                bytes.len(),
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `core_wallet_tx_builder_set_change_address` — override the change
/// address (network-checked Rust-side). Optional: `set_funding` also sets a
/// change address, so the `.coreToCore` send path does not call this.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderSetChangeAddress(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
    address: JString,
) {
    guard(&mut env, (), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle is 0");
            return;
        }
        let Some(address_c) = read_cstring_required(env, &address, "address") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_set_change_address(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
                address_c.as_ptr(),
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `core_wallet_tx_builder_preserve_output_order` — keep outputs in
/// insertion order instead of BIP-69 sorting them at build time. Required
/// for MAYACHAIN-style deposits (vault must stay VOUT0, memo VOUT1).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderPreserveOutputOrder(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
) {
    guard(&mut env, (), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle is 0");
            return;
        }
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_preserve_output_order(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `core_wallet_tx_builder_change_to_first_input` — route change to the
/// address of the first selected input (VIN0). Required for MAYACHAIN-style
/// deposits: MAYAChain identifies the depositor by VIN0 and pays refunds
/// there. Overrides any change address `set_funding` assigned.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderChangeToFirstInput(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
) {
    guard(&mut env, (), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle is 0");
            return;
        }
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_change_to_first_input(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `platform_wallet_default_withdrawal_core_fee_per_byte` — the Core fee
/// rate, in duffs/byte, a credit withdrawal pays when its caller does not
/// choose one.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_defaultWithdrawalCoreFeePerByte(
    mut env: JNIEnv,
    _class: JClass,
) -> jint {
    guard(&mut env, 0, |env| {
        let rate = platform_wallet_ffi::platform_wallet_default_withdrawal_core_fee_per_byte();
        match jint::try_from(rate) {
            Ok(rate) => rate,
            Err(_) => {
                throw_sdk_exception(env, 1, "default withdrawal fee rate does not fit a jint");
                0
            }
        }
    })
}

/// `WalletManagerNative.withdrawalPayout(managerHandle, amountCredits,
/// coreFeePerByte): LongArray`, over `platform_wallet_manager_withdrawal_payout`:
/// `[coreFee, payout, minimum]` in credits. A negative argument is refused here.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_withdrawalPayout(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    amount_credits: jlong,
    core_fee_per_byte: jint,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let (Ok(amount), Ok(rate)) = (
            u64::try_from(amount_credits),
            u32::try_from(core_fee_per_byte),
        ) else {
            throw_sdk_exception(
                env,
                1,
                "amountCredits and coreFeePerByte must be non-negative",
            );
            return ptr::null_mut();
        };
        let mut out = WithdrawalPayoutFFI::default();
        let result = unsafe {
            platform_wallet_manager_withdrawal_payout(
                manager_handle as Handle,
                amount,
                rate,
                &mut out,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        // None exceeds the amount, which came in as a jlong, or what a
        // 190-byte transaction at a u32 rate costs, below 2^50 credits.
        long_array(
            env,
            &[
                out.core_fee as jlong,
                out.payout as jlong,
                out.minimum as jlong,
            ],
        )
    })
}

/// `core_wallet_default_fee_rate_sat_per_kb` — the fee rate, in duffs/kB,
/// every new builder starts at and the wallet's own transactions pay.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreDefaultFeeRateSatPerKb(
    mut env: JNIEnv,
    _class: JClass,
) -> jlong {
    guard(&mut env, 0, |env| {
        let rate = platform_wallet_ffi::core_wallet_default_fee_rate_sat_per_kb();
        match jlong::try_from(rate) {
            Ok(rate) => rate,
            Err(_) => {
                throw_sdk_exception(env, 1, "default fee rate does not fit a jlong");
                0
            }
        }
    })
}

/// `core_wallet_default_fee_for_size` — the fee in duffs of a transaction of
/// `size_bytes` bytes at the default rate. Rejects a negative size.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreDefaultFeeForSize(
    mut env: JNIEnv,
    _class: JClass,
    size_bytes: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Ok(size_bytes) = u64::try_from(size_bytes) else {
            throw_sdk_exception(env, 1, "sizeBytes must not be negative");
            return 0;
        };
        let fee = platform_wallet_ffi::core_wallet_default_fee_for_size(size_bytes);
        jlong::try_from(fee).unwrap_or(jlong::MAX)
    })
}

/// `core_wallet_pooled_spendable_balance` — the gross balance a build funded
/// by `account_type` (0 BIP44, 1 BIP32, 2 CoinJoin, 3 AllSpendable) could
/// select from. `core_handle` is the core-wallet handle
/// (`platformWalletGetCore`), not the platform-wallet handle. Rejects an
/// unknown account type and a negative index at the boundary; a `u64` above
/// `jlong::MAX` is clamped.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletPooledSpendableBalance(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
    account_type: jni::sys::jint,
    account_index: jni::sys::jint,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(account_type) = core_account_type(account_type) else {
            throw_sdk_exception(
                env,
                1,
                "accountType must be 0=BIP44, 1=BIP32, 2=CoinJoin or 3=AllSpendable",
            );
            return 0;
        };
        let Ok(account_index) = u32::try_from(account_index) else {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return 0;
        };
        let mut balance: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::core_wallet_pooled_spendable_balance(
                core_handle as Handle,
                account_type,
                account_index,
                &mut balance,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        jlong::try_from(balance).unwrap_or(jlong::MAX)
    })
}

/// `core_wallet_pooled_max_sendable` — the largest amount a build funded by
/// `account_type` could pay out, net of the fee spending it costs, at
/// `fee_rate_sat_per_kb` duffs/kB (0 = the default rate). Same handle and
/// boundary checks as [coreWalletPooledSpendableBalance], plus a negative
/// rate (which would otherwise bit-cast to a huge `u64`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletPooledMaxSendable(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
    account_type: jni::sys::jint,
    account_index: jni::sys::jint,
    fee_rate_sat_per_kb: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(account_type) = core_account_type(account_type) else {
            throw_sdk_exception(
                env,
                1,
                "accountType must be 0=BIP44, 1=BIP32, 2=CoinJoin or 3=AllSpendable",
            );
            return 0;
        };
        let Ok(account_index) = u32::try_from(account_index) else {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return 0;
        };
        let Ok(fee_rate_sat_per_kb) = u64::try_from(fee_rate_sat_per_kb) else {
            throw_sdk_exception(env, 1, "feeRateSatPerKb must not be negative");
            return 0;
        };
        let mut max_sendable: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::core_wallet_pooled_max_sendable(
                core_handle as Handle,
                account_type,
                account_index,
                fee_rate_sat_per_kb,
                &mut max_sendable,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        jlong::try_from(max_sendable).unwrap_or(jlong::MAX)
    })
}

/// `core_wallet_tx_builder_set_fee_rate` — set the fee rate in duffs/kB.
/// Rejects a non-positive value at the boundary (a negative jlong would
/// otherwise bit-cast to a huge u64).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderSetFeeRate(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
    sat_per_kb: jlong,
) {
    guard(&mut env, (), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle is 0");
            return;
        }
        if sat_per_kb <= 0 {
            throw_sdk_exception(env, 1, "satPerKb must be positive");
            return;
        }
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_set_fee_rate(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
                sat_per_kb as u64,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `core_wallet_tx_builder_set_selection_strategy` — set the coin-selection
/// strategy by its `CoreSelectionStrategyFFI` discriminant (0 SmallestFirst,
/// 1 LargestFirst, 2 BranchAndBound, 3 OptimalConsolidation, 4 Random,
/// 5 All). Rejects an out-of-range value at the boundary.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderSetSelectionStrategy(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
    strategy: jni::sys::jint,
) {
    guard(&mut env, (), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle is 0");
            return;
        }
        let Some(strategy) = core_selection_strategy(strategy) else {
            throw_sdk_exception(env, 1, "selectionStrategy out of range (expected 0..=5)");
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_set_selection_strategy(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
                strategy,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `core_wallet_tx_builder_set_current_height` — set the chain-tip height
/// coin selection treats as the tip (advisory; `set_funding` /
/// `build_signed` override it with the wallet's last processed height).
/// Rejects a negative value at the boundary.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderSetCurrentHeight(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
    height: jni::sys::jint,
) {
    guard(&mut env, (), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle is 0");
            return;
        }
        if height < 0 {
            throw_sdk_exception(env, 1, "height must be non-negative");
            return;
        }
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_set_current_height(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
                height as u32,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Atomic finalizer: consumes a configured builder, performs funding and
/// ReservationSet insertion indivisibly in platform-wallet, drops the manager
/// lock, then invokes the mnemonic resolver to sign.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderFinalize(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
    wallet_handle: jlong,
    account_type: jint,
    account_index: jint,
    core_signer_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle must be non-zero");
            return 0;
        }
        // From this point JNI owns the builder. Any boundary validation error
        // must destroy it because Kotlin has already zeroed its owner token.
        let destroy_builder = || unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_destroy(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
            )
        };
        if wallet_handle == 0 || core_signer_handle == 0 {
            destroy_builder();
            throw_sdk_exception(env, 1, "wallet and signer handles must be non-zero");
            return 0;
        }
        let Some(account_type) = core_account_type(account_type) else {
            destroy_builder();
            throw_sdk_exception(env, 1, "accountType out of range (expected 0..=2)");
            return 0;
        };
        if account_index < 0 {
            destroy_builder();
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return 0;
        }
        let mut transaction_handle: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_finalize(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
                wallet_handle as Handle,
                account_type,
                account_index as u32,
                core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                &mut transaction_handle,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        transaction_handle as jlong
    })
}

/// `core_wallet_tx_builder_destroy` — free a builder created by
/// [coreTxBuilderNew] that was NOT consumed by [coreTxBuilderFinalize] /
/// [coreWalletFinalizeSignedPayment].
/// Safe on 0.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreTxBuilderDestroy(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
) {
    guard(&mut env, (), |_| {
        if builder == 0 {
            return;
        }
        // SAFETY: `builder` is a live, not-yet-destroyed FFITransactionBuilder
        // pointer from coreTxBuilderNew; destroy handles it exactly once.
        unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_destroy(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
            )
        };
    })
}

/// `core_wallet_sign_message` — sign `message` with the private key behind
/// `address` and return the base64 signature: a classic Dash signed message,
/// verifiable by Dash Core's `verifymessage` RPC, dashj's
/// `ECKey.verifyMessage`, and CrowdNode's server-side check.
///
/// `core_handle` is the transient core-wallet `Handle` from
/// [platformWalletGetCore]. `address` must be a P2PKH address of THIS wallet on
/// its network, belonging to a signable funds account — a foreign or watch-only
/// address throws `ErrorSigningKeyUnavailable` (31), while an unparseable,
/// wrong-network, or non-P2PKH address throws `ErrorInvalidParameter` (2).
/// `message` is signed verbatim (it is length-prefixed into the digest, so
/// trailing whitespace is significant). `core_signer_handle` is the manager's
/// `MnemonicResolverHandle`.
///
/// Moves no value: nothing is selected, reserved, broadcast, or persisted.
/// Returns the base64 signature as a `String`, or null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletSignMessage(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
    address: JString,
    message: JString,
    core_signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if core_handle == 0 {
            throw_sdk_exception(env, 1, "core handle is 0");
            return ptr::null_mut();
        }
        if core_signer_handle == 0 {
            throw_sdk_exception(env, 1, "coreSignerHandle is 0");
            return ptr::null_mut();
        }
        let Some(address) = read_cstring_required(env, &address, "address") else {
            return ptr::null_mut();
        };
        // The message is read leniently on emptiness — unlike `address`, an empty
        // string is a legitimate thing to sign (the digest length-prefixes it),
        // so `read_cstring_required` (which rejects empty) is wrong here. A JNI
        // read error still throws: silently signing the empty message when the
        // caller supplied text would produce a signature that verifies for a
        // message they never sent.
        if message.is_null() {
            throw_sdk_exception(env, 1, "message was null");
            return ptr::null_mut();
        }
        let message: String = match read_jstring(env, &message) {
            Ok(v) => v,
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("message {e}"));
                return ptr::null_mut();
            }
        };

        // Both cross as UTF-8 bytes + length (no trailing NUL), so an embedded
        // NUL cannot truncate what actually gets signed.
        let address_bytes = address.as_bytes();
        let message_bytes = message.as_bytes();

        let mut out_signature: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::core_wallet_sign_message(
                core_handle as Handle,
                address_bytes.as_ptr(),
                address_bytes.len(),
                message_bytes.as_ptr(),
                message_bytes.len(),
                core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                &mut out_signature as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if out_signature.is_null() {
            throw_sdk_exception(env, 1, "sign_message returned a NULL signature");
            return ptr::null_mut();
        }
        let signature = unsafe { CStr::from_ptr(out_signature) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::core_wallet_free_address(out_signature) };
        // A `new_string` failure must throw like every other failure path:
        // Kotlin declares a non-null return, so a bare null here would surface
        // as an unexplained NullPointerException at the platform-type boundary
        // instead of a DashSdkException.
        match env.new_string(signature) {
            Ok(s) => s.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "failed to allocate the signature string");
                ptr::null_mut()
            }
        }
    })
}

/// `platform_wallet_get_core` — resolve the transient core-wallet `Handle`
/// (as `jlong`) from a `PlatformWallet` handle, for [coreWalletBroadcastSignedTransaction].
/// Free with [coreWalletDestroy]. Returns 0 after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_platformWalletGetCore(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut core_handle: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_core(
                wallet_handle as Handle,
                &mut core_handle as *mut Handle,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        core_handle as jlong
    })
}

/// `core_wallet_next_receive_address` — the engine's next unused BIP-44
/// EXTERNAL (receive) address for `account_index`, base58-encoded.
///
/// Kotlin parity for the Swift binding (`SwiftDashSDKReceiveAddressReader`
/// → `coreWallet().nextReceiveAddress(accountIndex:)`): the engine answers
/// from its in-memory used-set, so this is authoritative over the Room
/// `core_addresses` mirror and needs no persistence read. Same cold-start
/// caveat as iOS documents: until SPV replay populates the used-set a
/// fresh install answers index 0.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletNextReceiveAddress(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
    account_index: jni::sys::jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if core_handle == 0 {
            throw_sdk_exception(env, 1, "core wallet handle is 0");
            return ptr::null_mut();
        }
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }

        let mut out_address: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::core_wallet_next_receive_address(
                core_handle as Handle,
                account_index as u32,
                &mut out_address as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_address.is_null() {
            throw_sdk_exception(env, 1, "next receive address returned NULL");
            return ptr::null_mut();
        }
        // Copy the address out, then free the Rust-owned C string with the
        // module's own free (`core_wallet_free_address`).
        let address = unsafe { CStr::from_ptr(out_address) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::core_wallet_free_address(out_address) };
        env.new_string(address)
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// `core_wallet_next_change_address` — the engine's next unused BIP-44
/// INTERNAL (change) address for `account_index`, base58-encoded. The
/// change-side twin of [coreWalletNextReceiveAddress]; same contract.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletNextChangeAddress(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
    account_index: jni::sys::jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if core_handle == 0 {
            throw_sdk_exception(env, 1, "core wallet handle is 0");
            return ptr::null_mut();
        }
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }

        let mut out_address: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::core_wallet_next_change_address(
                core_handle as Handle,
                account_index as u32,
                &mut out_address as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_address.is_null() {
            throw_sdk_exception(env, 1, "next change address returned NULL");
            return ptr::null_mut();
        }
        let address = unsafe { CStr::from_ptr(out_address) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::core_wallet_free_address(out_address) };
        env.new_string(address)
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Consume and broadcast an atomically finalized transaction handle.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletBroadcastSignedTransaction(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
    transaction_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if core_handle == 0 || transaction_handle == 0 {
            throw_sdk_exception(env, 1, "core and transaction handles must be non-zero");
            return ptr::null_mut();
        }
        let mut out_txid: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::core_wallet_broadcast_signed_transaction(
                core_handle as Handle,
                transaction_handle as Handle,
                &mut out_txid,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if out_txid.is_null() {
            // The broadcast went out: a handback failure.
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "broadcast returned a NULL txid",
            );
            return ptr::null_mut();
        }
        let txid = unsafe { CStr::from_ptr(out_txid) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::core_wallet_free_address(out_txid) };
        paid_jstring(env, &txid)
    })
}

#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletAbandonSignedTransaction(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
    transaction_handle: jlong,
) {
    guard(&mut env, (), |env| {
        if transaction_handle == 0 {
            return;
        }
        let result = unsafe {
            platform_wallet_ffi::core_wallet_abandon_signed_transaction(
                core_handle as Handle,
                transaction_handle as Handle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreSignedTransactionFree(
    mut env: JNIEnv,
    _class: JClass,
    transaction_handle: jlong,
) {
    guard(&mut env, (), |_| {
        if transaction_handle != 0 {
            platform_wallet_ffi::core_wallet_signed_transaction_free(transaction_handle as Handle);
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreSignedTransactionFee(
    mut env: JNIEnv,
    _class: JClass,
    transaction_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut fee = 0u64;
        let result = unsafe {
            platform_wallet_ffi::core_wallet_signed_transaction_fee(
                transaction_handle as Handle,
                &mut fee,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        fee as jlong
    })
}

/// `core_wallet_signed_transaction_bytes` — the consensus-serialized
/// signed transaction bytes of a finalized-transaction handle from
/// [coreTxBuilderFinalize], WITHOUT consuming the ownership token (mirror of
/// Swift's `FinalizedCoreTransaction.serializedData()`). Lets the caller
/// assert the deposit shape (e.g. MAYACHAIN's vault/OP_RETURN/change output
/// order) before deciding to broadcast. The FFI-owned buffer is copied into
/// the returned `byte[]` and freed here.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreSignedTransactionBytes(
    mut env: JNIEnv,
    _class: JClass,
    transaction_handle: jlong,
) -> jni::sys::jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if transaction_handle == 0 {
            throw_sdk_exception(env, 1, "transaction handle is 0");
            return ptr::null_mut();
        }
        let mut bytes_ptr: *mut u8 = ptr::null_mut();
        let mut bytes_len: usize = 0;
        let result = unsafe {
            platform_wallet_ffi::core_wallet_signed_transaction_bytes(
                transaction_handle as Handle,
                &mut bytes_ptr,
                &mut bytes_len,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if bytes_ptr.is_null() || bytes_len == 0 {
            // A signed transaction is never 0 bytes — same check Swift makes.
            throw_sdk_exception(
                env,
                1,
                "FFI returned success but finalized transaction bytes were empty",
            );
            return ptr::null_mut();
        }
        // Copy into a JVM array, then free the FFI-owned buffer on every path.
        let array = {
            let slice = unsafe { std::slice::from_raw_parts(bytes_ptr, bytes_len) };
            env.byte_array_from_slice(slice)
        };
        unsafe { platform_wallet_ffi::platform_wallet_bytes_free(bytes_ptr, bytes_len) };
        array.map(|a| a.into_raw()).unwrap_or(ptr::null_mut())
    })
}

/// `core_wallet_destroy` — release a transient core-wallet handle from
/// [platformWalletGetCore]. Safe on 0.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletDestroy(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
) {
    guard(&mut env, (), |env| {
        if core_handle == 0 {
            return;
        }
        let result = unsafe { platform_wallet_ffi::core_wallet_destroy(core_handle as Handle) };
        let _ = take_pwffi_error(env, result);
    })
}

// ── Deferred build → broadcast/release core-send (BIP70/BIP270) ───────
//
// ADDITIVE surface over the immediate [coreTxBuilderFinalize] +
// [coreWalletBroadcastSignedTransaction] send path:
// [coreWalletFinalizeSignedPayment] atomically funds, reserves, signs, and
// registers a builder in one native call, returning the raw bytes to hand to a
// merchant server; the reservation is then broadcast on ack — or released on
// nack/abandonment. Backed by the process-global registry in `platform_wallet_ffi`
// (`core_wallet_signed_payment_*`). See `SignedPaymentRegistry`.

/// `core_wallet_signed_payment_finalize_with_deliverable` — atomically fund,
/// reserve, sign, and register a builder for deferred (BIP70/BIP270) submission
/// in ONE native operation. Selection and reservation commit as a single unit under the
/// wallet-manager lock, so concurrent deferred builds (or a deferred build
/// racing an immediate send) can no longer double-select an input. CONSUMES
/// [builder]. `accountType`/`accountIndex` are the funding account (0 BIP44,
/// 1 BIP32, 2 CoinJoin); [coreSignerHandle] is a `MnemonicResolverHandle`.
///
/// Returns a big-endian BLOB decoded into a `SignedCoreTransaction`:
/// `u64 token, u64 feeDuffs, u64 deliverableDuffs, u32 txidLen, txid utf8,
/// u32 txBytesLen, txBytes`. `deliverableDuffs` is the value of the sole
/// non-OP_RETURN output of the REGISTERED transaction (0 when the payment has
/// no single destination) — computed Rust-side so the host never re-derives it
/// from its own copy of the bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletFinalizeSignedPayment(
    mut env: JNIEnv,
    _class: JClass,
    builder: jlong,
    wallet_handle: jlong,
    account_type: jni::sys::jint,
    account_index: jni::sys::jint,
    core_signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if builder == 0 {
            throw_sdk_exception(env, 1, "builder handle must be non-zero");
            return ptr::null_mut();
        }
        // From here JNI owns the builder. Any pre-call boundary validation must
        // destroy it, because Kotlin has already zeroed its owner token.
        let destroy_builder = || unsafe {
            platform_wallet_ffi::core_wallet_tx_builder_destroy(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
            )
        };
        if wallet_handle == 0 || core_signer_handle == 0 {
            destroy_builder();
            throw_sdk_exception(env, 1, "wallet and signer handles must be non-zero");
            return ptr::null_mut();
        }
        let Some(account_type) = core_account_type(account_type) else {
            destroy_builder();
            throw_sdk_exception(env, 1, "accountType out of range (expected 0..=2)");
            return ptr::null_mut();
        };
        if account_index < 0 {
            destroy_builder();
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }

        // Own an out `FFICoreTransaction` on the heap; its fields are private to
        // the FFI crate, so allocate it zeroed and let the FFI fill it in place.
        let mut boxed: Box<std::mem::MaybeUninit<platform_wallet_ffi::FFICoreTransaction>> =
            Box::new(std::mem::MaybeUninit::zeroed());
        let out_tx = boxed
            .as_mut_ptr()
            .cast::<platform_wallet_ffi::FFICoreTransaction>();

        let mut token: u64 = 0;
        let mut fee: u64 = 0;
        let mut out_txid: *mut c_char = ptr::null_mut();
        let mut out_bytes_ptr: *const u8 = ptr::null();
        let mut out_bytes_len: usize = 0;
        let mut deliverable: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::core_wallet_signed_payment_finalize_with_deliverable(
                builder as *mut platform_wallet_ffi::FFITransactionBuilder,
                wallet_handle as Handle,
                account_type,
                account_index as u32,
                core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                &mut token as *mut u64,
                &mut fee as *mut u64,
                &mut out_txid as *mut *mut c_char,
                out_tx,
                &mut out_bytes_ptr as *mut *const u8,
                &mut out_bytes_len as *mut usize,
                &mut deliverable as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            // The FFI freed the builder on the error path and left the out struct
            // zeroed (null tx_bytes); dropping `boxed` frees only the box.
            return ptr::null_mut();
        }
        if out_txid.is_null() {
            unsafe { platform_wallet_ffi::core_wallet_transaction_free(out_tx) };
            // The registration already committed and holds the funding
            // reservation; release the token so a defensive-branch failure
            // doesn't orphan it to the TTL backstop (same policy as the
            // byte-array failure path below).
            let _ = unsafe { platform_wallet_ffi::core_wallet_signed_payment_release(token) };
            throw_sdk_exception(env, 1, "finalize returned a NULL txid");
            return ptr::null_mut();
        }

        // Copy the txid out, then free the Rust-owned C string.
        let txid = unsafe { CStr::from_ptr(out_txid) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::core_wallet_free_address(out_txid) };

        // Copy the raw tx bytes (they borrow the still-live `out_tx` buffer).
        let tx_bytes: &[u8] = if out_bytes_ptr.is_null() || out_bytes_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(out_bytes_ptr, out_bytes_len) }
        };

        // Assemble the big-endian BLOB (matches the register decoder).
        let txid_bytes = txid.into_bytes();
        let mut blob = Vec::with_capacity(8 + 8 + 8 + 4 + txid_bytes.len() + 4 + tx_bytes.len());
        blob.extend_from_slice(&token.to_be_bytes());
        blob.extend_from_slice(&fee.to_be_bytes());
        blob.extend_from_slice(&deliverable.to_be_bytes());
        blob.extend_from_slice(&(txid_bytes.len() as u32).to_be_bytes());
        blob.extend_from_slice(&txid_bytes);
        blob.extend_from_slice(&(tx_bytes.len() as u32).to_be_bytes());
        blob.extend_from_slice(tx_bytes);
        let out = match env.byte_array_from_slice(&blob) {
            Ok(array) => array.into_raw(),
            Err(_) => {
                // The registration already committed and is holding the funding
                // reservation; release the token so it isn't orphaned to the TTL
                // backstop when Kotlin never receives it.
                let _ = unsafe { platform_wallet_ffi::core_wallet_signed_payment_release(token) };
                ptr::null_mut()
            }
        };

        // Free the tx bytes now that they are copied into the blob; `boxed` frees
        // the outer box on scope exit.
        unsafe { platform_wallet_ffi::core_wallet_transaction_free(out_tx) };
        out
    })
}

/// `core_wallet_signed_payment_broadcast` — broadcast the payment behind
/// `token`, releasing/keeping its reservation per the broadcast outcome and
/// consuming the token. Rather than double-broadcasting, an unusable token
/// throws one of three sibling codes: `ErrorStaleReservationToken` (34, aged
/// out), `ErrorReservationTokenConsumed` (35, unknown / already broadcast /
/// already released), or `ErrorReservationWalletMismatch` (36, different wallet
/// generation). `coreHandle` must resolve to the wallet the token was minted
/// against. Returns the txid as a lowercase hex string.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletBroadcastSignedPayment(
    mut env: JNIEnv,
    _class: JClass,
    core_handle: jlong,
    token: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut out_txid: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::core_wallet_signed_payment_broadcast(
                core_handle as Handle,
                token as u64,
                &mut out_txid as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if out_txid.is_null() {
            // The broadcast went out: a handback failure.
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "broadcast returned a NULL txid",
            );
            return ptr::null_mut();
        }
        let txid = unsafe { CStr::from_ptr(out_txid) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::core_wallet_free_address(out_txid) };
        paid_jstring(env, &txid)
    })
}

/// `core_wallet_signed_payment_release` — release the funding reservation
/// behind `token` and drop it. Idempotent: releasing an unknown / already-
/// consumed token is a silent no-op (never throws the stale-token error).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_coreWalletReleaseSignedPayment(
    mut env: JNIEnv,
    _class: JClass,
    token: jlong,
) {
    guard(&mut env, (), |env| {
        let result =
            unsafe { platform_wallet_ffi::core_wallet_signed_payment_release(token as u64) };
        let _ = take_pwffi_error(env, result);
    })
}

/// Enumerate this wallet's Platform-payment addresses with their cached
/// credit balances, returning a flat `byte[]` BLOB for the top-up
/// funding-input builder (`TopUpIdentityScreen`).
///
/// Single composite entry point (mirrors [`walletCoreSendToAddresses`]):
/// resolves the transient platform-address wallet handle via
/// `platform_wallet_get_platform`, reads
/// `platform_address_wallet_addresses_with_balances`, frees the Rust-owned
/// balances array and the transient handle, then returns. No orchestration
/// crosses the JNI boundary.
///
/// BLOB layout (big-endian): `u32 rowCount` then per row
/// `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash, u64 balance` — the
/// same shape the top-up inputs BLOB consumes, so the Kotlin caller can
/// filter/greedily pack rows into a funding request without re-marshalling.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletAddressesWithBalances(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Resolve the transient platform-address wallet handle.
        let mut addr_handle: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_platform(
                wallet_handle as Handle,
                &mut addr_handle as *mut Handle,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        // Enumerate; must free the balances array and the transient handle
        // on every exit path.
        let mut entries: *mut platform_wallet_ffi::AddressBalanceEntryFFI = ptr::null_mut();
        let mut count: usize = 0;
        let enum_result = unsafe {
            platform_wallet_ffi::platform_address_wallet_addresses_with_balances(
                addr_handle,
                &mut entries as *mut *mut platform_wallet_ffi::AddressBalanceEntryFFI,
                &mut count as *mut usize,
            )
        };

        let out = if take_pwffi_error(env, enum_result) {
            ptr::null_mut()
        } else {
            // Serialize into the BLOB before freeing the Rust-owned array.
            let mut blob = Vec::with_capacity(4 + count * 29);
            blob.extend_from_slice(&(count as u32).to_be_bytes());
            if !entries.is_null() && count > 0 {
                let rows = unsafe { std::slice::from_raw_parts(entries, count) };
                for row in rows {
                    blob.push(row.address.address_type);
                    blob.extend_from_slice(&row.address.hash);
                    blob.extend_from_slice(&row.balance.to_be_bytes());
                }
            }
            unsafe {
                platform_wallet_ffi::platform_address_wallet_free_address_balances(entries, count)
            };
            env.byte_array_from_slice(&blob)
                .map(|a| a.into_raw())
                .unwrap_or(ptr::null_mut())
        };

        // Release the transient platform-address wallet handle.
        let destroy_result =
            unsafe { platform_wallet_ffi::platform_address_wallet_destroy(addr_handle) };
        if !env.exception_check().unwrap_or(false) {
            let _ = take_pwffi_error(env, destroy_result);
        } else {
            unsafe { platform_wallet_ffi_result_free(&mut { destroy_result }) };
        }

        out
    })
}

// ── Asset-lock funding of Platform addresses ──────────────────────────

/// Decode the recipient BLOB into `FundingAddressEntryFFI` rows.
///
/// BLOB layout (big-endian): `u32 rowCount` then per row
/// `u8 addressType, u8[20] hash, u8 hasBalance (0/1), u64 balance`.
///
/// This used to also derive the `ReduceOutput` fee step from the row's
/// position in the blob. That was WRONG: consensus resolves
/// `ReduceOutput(i)` against the outputs `BTreeMap`'s lexicographic key
/// order, not the caller's list order, so the fee landed on a payee's
/// explicit output whenever the remainder recipient was not also first
/// lexicographically. The index is now derived inside `platform-wallet`
/// from the recipient map itself (`remainder_fee_strategy`), and the
/// FFI's `fee_strategy` parameters are ignored.
///
/// Returns the entries, or throws + returns `None` on a malformed blob.
fn decode_funding_recipients(
    env: &mut JNIEnv,
    arr: &JByteArray,
) -> Option<Vec<platform_wallet_ffi::FundingAddressEntryFFI>> {
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "recipients blob was null/invalid");
            return None;
        }
    };
    let mut cursor = 0usize;
    let read = |cursor: &mut usize, n: usize| -> Option<Vec<u8>> {
        if *cursor + n > bytes.len() {
            return None;
        }
        let s = bytes[*cursor..*cursor + n].to_vec();
        *cursor += n;
        Some(s)
    };
    let Some(count_bytes) = read(&mut cursor, 4) else {
        throw_sdk_exception(env, 1, "recipients blob truncated (row count)");
        return None;
    };
    let count = u32::from_be_bytes(count_bytes.as_slice().try_into().ok()?) as usize;
    // Length-before-allocation guard: rows are variable but each consumes
    // at least one byte, so `count` can never exceed the remaining
    // payload — bounds `with_capacity` against a hostile raw-JNI blob.
    if count > bytes.len() - cursor {
        throw_sdk_exception(
            env,
            1,
            &format!("recipients blob claims {count} rows but body is too short"),
        );
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let Some(type_byte) = read(&mut cursor, 1) else {
            throw_sdk_exception(
                env,
                1,
                &format!("recipients blob truncated at row {i} type"),
            );
            return None;
        };
        let Some(hash_bytes) = read(&mut cursor, 20) else {
            throw_sdk_exception(
                env,
                1,
                &format!("recipients blob truncated at row {i} hash"),
            );
            return None;
        };
        let Some(has_balance_byte) = read(&mut cursor, 1) else {
            throw_sdk_exception(
                env,
                1,
                &format!("recipients blob truncated at row {i} hasBalance"),
            );
            return None;
        };
        let Some(balance_bytes) = read(&mut cursor, 8) else {
            throw_sdk_exception(
                env,
                1,
                &format!("recipients blob truncated at row {i} balance"),
            );
            return None;
        };
        let mut hash = [0u8; 20];
        hash.copy_from_slice(&hash_bytes);
        let has_balance = has_balance_byte[0] != 0;
        let balance = u64::from_be_bytes(balance_bytes.as_slice().try_into().ok()?);
        // The Kotlin encoder writes this field from a signed long; a set
        // sign bit means a negative amount crossed the boundary — reject
        // rather than treat it as a huge unsigned credit value.
        if balance & (1 << 63) != 0 {
            throw_sdk_exception(
                env,
                1,
                &format!("recipients blob row {i} credits amount out of range"),
            );
            return None;
        }
        entries.push(platform_wallet_ffi::FundingAddressEntryFFI {
            address: platform_wallet_ffi::PlatformAddressFFI {
                address_type: type_byte[0],
                hash,
            },
            has_balance,
            balance,
        });
    }
    // The "exactly one remainder recipient" rule is enforced by
    // `platform-wallet`'s pre-flight, which returns a typed error before
    // anything is broadcast.
    Some(entries)
}

/// Decode the credit-outputs BLOB for a wallet-signed platform-address
/// transfer into `AddressBalanceEntryFFI` rows.
///
/// The blob uses the shared credit-row format parsed by
/// [`parse_credit_rows`]: `u32 rowCount` then per row
/// `u8 addressType (0 P2PKH only), u8[20] hash, u64 credits`, big-endian.
/// The row's `balance` carries the credits to route to that recipient;
/// `nonce` / `account_index` / `address_index` / `as_of_height` are left `0`
/// (the FFI only reads the address + amount for a transfer output).
fn decode_transfer_outputs(
    bytes: &[u8],
) -> Result<Vec<platform_wallet_ffi::AddressBalanceEntryFFI>, String> {
    let rows = parse_credit_rows(bytes, "outputs blob")?;
    Ok(rows
        .into_iter()
        .map(
            |(address_type, hash, credits)| platform_wallet_ffi::AddressBalanceEntryFFI {
                address: platform_wallet_ffi::PlatformAddressFFI { address_type, hash },
                balance: credits,
                nonce: 0,
                account_index: 0,
                address_index: 0,
                // Request path names only outputs/amounts — 0 per the FFI doc
                // (the height pin is a persistence-round-trip concern).
                as_of_height: 0,
            },
        )
        .collect())
}

/// [`decode_transfer_outputs`] over a Java `byte[]`. Returns `None` (after
/// throwing) on a null array or a malformed / truncated blob.
fn decode_credit_outputs(
    env: &mut JNIEnv,
    arr: &JByteArray,
) -> Option<Vec<platform_wallet_ffi::AddressBalanceEntryFFI>> {
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "outputs blob was null/invalid");
            return None;
        }
    };
    match decode_transfer_outputs(&bytes) {
        Ok(outputs) => Some(outputs),
        Err(msg) => {
            throw_sdk_exception(env, 1, &msg);
            None
        }
    }
}

/// Serialize a `PlatformAddressChangeSetFFI` into a `byte[]` blob:
/// `u32 rowCount` then per row `u8 addressType, u8[20] hash, u64 balance`.
///
/// # Safety
/// `changeset` must be a valid changeset freshly returned by the FFI.
unsafe fn encode_changeset(
    changeset: &platform_wallet_ffi::PlatformAddressChangeSetFFI,
) -> Option<Vec<u8>> {
    let count = changeset.updated_count;
    // A count with no rows, or one past `u32`, is not a changeset Kotlin
    // can read back: refuse it instead of encoding rows that are not there.
    let count_u32 = u32::try_from(count).ok()?;
    if count > 0 && changeset.updated.is_null() {
        return None;
    }
    let mut blob = Vec::with_capacity(4 + count * 29);
    blob.extend_from_slice(&count_u32.to_be_bytes());
    if count > 0 {
        let rows = std::slice::from_raw_parts(changeset.updated, count);
        for row in rows {
            blob.push(row.address.address_type);
            blob.extend_from_slice(&row.address.hash);
            blob.extend_from_slice(&row.balance.to_be_bytes());
        }
    }
    Some(blob)
}

/// The changeset of a paid address call that succeeded, as the Java byte
/// array [`encode_changeset`] lays out, freed afterwards. A changeset that
/// cannot be encoded (rows missing for its count) or held by the JVM is a
/// handback failure: the call already went through.
///
/// # Safety
/// `changeset` must be the one the platform-wallet call filled, not yet freed.
unsafe fn paid_changeset(
    env: &mut JNIEnv,
    changeset: &platform_wallet_ffi::PlatformAddressChangeSetFFI,
) -> jbyteArray {
    let blob = encode_changeset(changeset);
    platform_wallet_ffi::platform_address_wallet_free_changeset(
        changeset as *const platform_wallet_ffi::PlatformAddressChangeSetFFI,
    );
    match blob {
        Some(blob) => paid_byte_array(env, &blob),
        None => {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorSerialization,
                "the call succeeded but its changeset could not be read",
            );
            ptr::null_mut()
        }
    }
}

/// Which recipient-ownership rule an asset-lock funding call asks
/// `platform-wallet` to enforce. The JNI bodies are otherwise identical, so
/// the choice is a single parameter rather than four copies of the
/// get/fund/free/destroy sequence.
#[derive(Clone, Copy)]
enum FundRecipientScope {
    /// Every recipient must belong to `platformAccountIndex`
    /// (`platform_address_wallet_*fund_from_asset_lock_signer`).
    Owned,
    /// Explicit-amount recipients may be any P2PKH address; the single
    /// remainder must still belong to `platformAccountIndex`
    /// (`platform_address_wallet_*fund_from_asset_lock_external_signer`).
    External,
}

/// Run one platform-address FFI that writes a changeset (an asset-lock
/// funding, or a typed transfer) against a transient platform-address
/// wallet handle and return its changeset as a `byte[]` blob.
///
/// Resolves the handle (`platform_wallet_get_platform`), calls `fund` with it
/// and an empty changeset, encodes + frees the changeset on success, then
/// destroys the handle. The FFI error (if any) is thrown; a destroy error is
/// thrown only when nothing was thrown before it. Returns null when an
/// exception is pending.
pub(crate) fn run_address_funding<F>(env: &mut JNIEnv, wallet_handle: jlong, fund: F) -> jbyteArray
where
    F: FnOnce(
        Handle,
        *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
    ) -> PlatformWalletFFIResult,
{
    let mut addr_handle: Handle = 0;
    let result = unsafe {
        platform_wallet_ffi::platform_wallet_get_platform(
            wallet_handle as Handle,
            &mut addr_handle as *mut Handle,
        )
    };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }

    let mut changeset = platform_wallet_ffi::PlatformAddressChangeSetFFI {
        updated: ptr::null_mut(),
        updated_count: 0,
    };
    let fund_result = fund(
        addr_handle,
        &mut changeset as *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
    );

    let out = if take_pwffi_error(env, fund_result) {
        ptr::null_mut()
    } else {
        unsafe { paid_changeset(env, &changeset) }
    };

    let destroy_result =
        unsafe { platform_wallet_ffi::platform_address_wallet_destroy(addr_handle) };
    if !env.exception_check().unwrap_or(false) {
        let _ = take_pwffi_error(env, destroy_result);
    } else {
        unsafe { platform_wallet_ffi_result_free(&mut { destroy_result }) };
    }

    out
}

/// Signature shared by the two fresh-build address-funding FFIs.
type FundFromAssetLockFfi = unsafe extern "C" fn(
    Handle,
    u64,
    u64,
    u32,
    u32,
    *const platform_wallet_ffi::FundingAddressEntryFFI,
    usize,
    *const platform_wallet_ffi::FeeStrategyStepFFI,
    usize,
    *mut rs_sdk_ffi::SignerHandle,
    *mut rs_sdk_ffi::MnemonicResolverHandle,
    *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
    platform_wallet_ffi::AssetLockBuiltFn,
    *mut c_void,
) -> PlatformWalletFFIResult;

/// Signature shared by the two resume address-funding FFIs.
type ResumeFundFromAssetLockFfi = unsafe extern "C" fn(
    Handle,
    *const platform_wallet_ffi::OutPointFFI,
    u32,
    *const platform_wallet_ffi::FundingAddressEntryFFI,
    usize,
    *const platform_wallet_ffi::FeeStrategyStepFFI,
    usize,
    *mut rs_sdk_ffi::SignerHandle,
    *mut rs_sdk_ffi::MnemonicResolverHandle,
    *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult;

/// The fresh-build FFI that enforces `scope`'s recipient rule.
fn fund_ffi_for(scope: FundRecipientScope) -> FundFromAssetLockFfi {
    match scope {
        FundRecipientScope::Owned => {
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_signer
        }
        FundRecipientScope::External => {
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_external_signer
        }
    }
}

/// The resume FFI that enforces `scope`'s recipient rule.
fn resume_ffi_for(scope: FundRecipientScope) -> ResumeFundFromAssetLockFfi {
    match scope {
        FundRecipientScope::Owned => {
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_signer
        }
        FundRecipientScope::External => {
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_external_signer
        }
    }
}

/// Signature shared by the two fresh-build address-funding FFIs that take
/// typed recipients.
type FundFromAssetLockTypedFfi = unsafe extern "C" fn(
    Handle,
    u64,
    u64,
    u32,
    u32,
    *const platform_wallet_ffi::PlatformAddressDestinationFundingFFI,
    usize,
    *mut rs_sdk_ffi::SignerHandle,
    *mut rs_sdk_ffi::MnemonicResolverHandle,
    *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
    platform_wallet_ffi::AssetLockBuiltFn,
    *mut c_void,
) -> PlatformWalletFFIResult;

/// Signature shared by the two resume address-funding FFIs that take typed
/// recipients.
type ResumeFundFromAssetLockTypedFfi = unsafe extern "C" fn(
    Handle,
    *const platform_wallet_ffi::OutPointFFI,
    u32,
    *const platform_wallet_ffi::PlatformAddressDestinationFundingFFI,
    usize,
    *mut rs_sdk_ffi::SignerHandle,
    *mut rs_sdk_ffi::MnemonicResolverHandle,
    *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult;

/// The fresh-build typed FFI that enforces `scope`'s recipient rule.
fn fund_typed_ffi_for(scope: FundRecipientScope) -> FundFromAssetLockTypedFfi {
    match scope {
        FundRecipientScope::Owned => {
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_signer_typed
        }
        FundRecipientScope::External => {
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_external_signer_typed
        }
    }
}

/// The resume typed FFI that enforces `scope`'s recipient rule.
fn resume_typed_ffi_for(scope: FundRecipientScope) -> ResumeFundFromAssetLockTypedFfi {
    match scope {
        FundRecipientScope::Owned => {
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_signer_typed
        }
        FundRecipientScope::External => {
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed
        }
    }
}

/// [`FundFromAssetLockTypedFfi`] with the evidence slot last: the
/// `_with_wait_result` forms.
type FundFromAssetLockTypedEvidenceFfi = unsafe extern "C" fn(
    Handle,
    u64,
    u64,
    u32,
    u32,
    *const platform_wallet_ffi::PlatformAddressDestinationFundingFFI,
    usize,
    *mut rs_sdk_ffi::SignerHandle,
    *mut rs_sdk_ffi::MnemonicResolverHandle,
    *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
    platform_wallet_ffi::AssetLockBuiltFn,
    *mut c_void,
    *mut *mut c_char,
) -> PlatformWalletFFIResult;

/// [`ResumeFundFromAssetLockTypedFfi`] with the evidence slot last.
type ResumeFundFromAssetLockTypedEvidenceFfi = unsafe extern "C" fn(
    Handle,
    *const platform_wallet_ffi::OutPointFFI,
    u32,
    *const platform_wallet_ffi::PlatformAddressDestinationFundingFFI,
    usize,
    *mut rs_sdk_ffi::SignerHandle,
    *mut rs_sdk_ffi::MnemonicResolverHandle,
    *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
    *mut *mut c_char,
) -> PlatformWalletFFIResult;

/// The fresh-build typed evidence FFI that enforces `scope`'s recipient rule.
fn fund_typed_evidence_ffi_for(scope: FundRecipientScope) -> FundFromAssetLockTypedEvidenceFfi {
    match scope {
        FundRecipientScope::Owned => {
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_signer_typed_with_wait_result
        }
        FundRecipientScope::External => {
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_external_signer_typed_with_wait_result
        }
    }
}

/// The resume typed evidence FFI that enforces `scope`'s recipient rule.
fn resume_typed_evidence_ffi_for(
    scope: FundRecipientScope,
) -> ResumeFundFromAssetLockTypedEvidenceFfi {
    match scope {
        FundRecipientScope::Owned => {
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_signer_typed_with_wait_result
        }
        FundRecipientScope::External => {
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed_with_wait_result
        }
    }
}

/// Where a typed funding export hands the evidence of its wait: a Kotlin
/// `waitResultOut` slot, read before anything is sent.
struct FundingEvidence<'a, 'local> {
    wait_result_out: &'a JObjectArray<'local>,
    wanted: jboolean,
}

/// Reads `wait_result_out` for a funding export that takes one; throws code 1
/// and returns `Err` for a slot that is not a single element.
fn funding_evidence<'a, 'local>(
    env: &mut JNIEnv,
    wait_result_out: Option<&'a JObjectArray<'local>>,
) -> Result<Option<FundingEvidence<'a, 'local>>, ()> {
    match wait_result_out {
        None => Ok(None),
        Some(wait_result_out) => match wanted_into(env, wait_result_out) {
            Some(wanted) => Ok(Some(FundingEvidence {
                wait_result_out,
                wanted,
            })),
            None => Err(()),
        },
    }
}

/// The row format of a funding export's recipient BLOB, and where its
/// evidence goes. Only the typed rows can carry an evidence slot: the fixed
/// rows name P2PKH addresses only and their exports call the plain C forms,
/// so a fixed funding has no slot for the helpers to ignore.
#[derive(Clone, Copy)]
enum RecipientRows<'a, 'local> {
    /// [`decode_funding_recipients`]: a type byte and a 20-byte hash per
    /// row, P2PKH only.
    Fixed,
    /// [`parse_destination_funding_rows`]: each address's storage bytes
    /// with their length, any address type; with the export's
    /// `waitResultOut`, or `None` for an export that hands out no evidence.
    Typed(Option<&'a JObjectArray<'local>>),
}

/// A recipient BLOB decoded per its [`RecipientRows`] format; typed rows keep
/// their evidence slot, read.
enum DecodedRecipients<'a, 'local> {
    Fixed(Vec<platform_wallet_ffi::FundingAddressEntryFFI>),
    Typed(
        Vec<DestinationFundingRow>,
        Option<FundingEvidence<'a, 'local>>,
    ),
}

/// Decode `recipients_blob` as `rows` says, reading a typed funding's
/// evidence slot first; throws and returns `None` on a malformed BLOB or a
/// slot that is not a single element. Runs before anything is sent.
fn decode_recipients<'a, 'local>(
    env: &mut JNIEnv,
    rows: RecipientRows<'a, 'local>,
    recipients_blob: &JByteArray,
) -> Option<DecodedRecipients<'a, 'local>> {
    match rows {
        RecipientRows::Fixed => {
            decode_funding_recipients(env, recipients_blob).map(DecodedRecipients::Fixed)
        }
        RecipientRows::Typed(wait_result_out) => {
            let evidence = funding_evidence(env, wait_result_out).ok()?;
            let rows = decode_rows(
                env,
                recipients_blob,
                "recipients blob",
                parse_destination_funding_rows,
            )?;
            Some(DecodedRecipients::Typed(rows, evidence))
        }
    }
}

/// `AssetLockBuiltFn` trampoline into a Kotlin `AssetLockBuiltBridge`.
///
/// Calls `bridge.onAssetLockBuilt(byte[36])` with the raw outpoint
/// (`txid_le[32] || vout_le[4]`). Rust invokes it at most once, on the
/// funding call's worker thread, after the lock transaction is signed and
/// before its row is persisted or it is broadcast. The thread is attached as
/// a daemon; a Kotlin exception is cleared and a panic caught, because the
/// callback cannot fail the funding (fire-and-forget, like
/// `seed_pool_progress_trampoline`).
///
/// # Safety
/// `context`, when non-null, must be a live `GlobalRef` pointer for the
/// duration of the funding call; `out_point_36`, when non-null, must point
/// to 36 readable bytes for the duration of this call.
pub(crate) unsafe extern "C" fn asset_lock_built_trampoline(
    context: *mut c_void,
    out_point_36: *const u8,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() || out_point_36.is_null() {
            return;
        }
        let Some(vm) = JVM.get() else { return };
        let Ok(mut env) = vm.attach_current_thread_as_daemon() else {
            return;
        };
        // SAFETY: `context` is a live GlobalRef pinned for the call duration.
        let bridge = &*(context as *const GlobalRef);
        // SAFETY: the FFI hands 36 valid bytes for the duration of this call.
        let bytes = std::slice::from_raw_parts(out_point_36, 36);
        let call = env.with_local_frame(4, |env| -> Result<(), jni::errors::Error> {
            let arr = env.byte_array_from_slice(bytes)?;
            env.call_method(
                bridge.as_obj(),
                "onAssetLockBuilt",
                "([B)V",
                &[JValue::Object(&arr)],
            )?;
            Ok(())
        });
        if call.is_err() {
            let _ = env.exception_clear();
        }
    }));
}

/// Test-only driver for [`asset_lock_built_trampoline`], bound by
/// `AssetLockBuiltTrampolineDriver` in the Kotlin androidTest source set.
///
/// The funding path reaches the trampoline only after a wallet has built a
/// lock, so the wallet-free binding tests could not run it. This export
/// pins each bridge in a `GlobalRef` (as `fund_from_asset_lock` does) and
/// invokes the production trampoline for each, in order, on ONE freshly
/// spawned native thread with `out_point` as the payload, joining before it
/// returns. A throwing bridge followed by a recording one therefore checks
/// the exception is cleared on the same worker.
///
/// Compiled only with `debug_assertions` (`build_android.sh --profile dev`,
/// which CI's emulator job uses); the release library does not export it.
#[cfg(debug_assertions)]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AssetLockBuiltTrampolineDriver_invokeOnNativeThread(
    mut env: JNIEnv,
    _this: JObject,
    bridges: JObjectArray,
    out_point: JByteArray,
) {
    guard(&mut env, (), |env| {
        let bytes = match env.convert_byte_array(&out_point) {
            Ok(bytes) if bytes.len() == 36 => bytes,
            _ => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "outPoint must be exactly 36 bytes");
                return;
            }
        };
        let pinned = (|| -> jni::errors::Result<Vec<GlobalRef>> {
            let len = env.get_array_length(&bridges)?;
            (0..len)
                .map(|i| {
                    let bridge = env.get_object_array_element(&bridges, i)?;
                    env.new_global_ref(bridge)
                })
                .collect()
        })();
        let globals = match pinned {
            Ok(globals) => globals,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "bridges could not be pinned");
                return;
            }
        };
        // Raw pointers are `!Send`; the addresses cross as `usize`. `globals`
        // outlives the join, so each pointer stays live for the worker.
        let contexts: Vec<usize> = globals
            .iter()
            .map(|global| global as *const GlobalRef as usize)
            .collect();
        let worker = std::thread::spawn(move || {
            for context in contexts {
                // SAFETY: `context` is a live GlobalRef (pinned by `globals`
                // until after the join) and `bytes` holds 36 bytes.
                unsafe { asset_lock_built_trampoline(context as *mut c_void, bytes.as_ptr()) };
            }
        });
        let joined = worker.join();
        drop(globals);
        if joined.is_err() {
            throw_sdk_exception(
                env,
                99,
                "asset-lock-built trampoline driver thread panicked",
            );
        }
    })
}

/// Shared body of `walletFundFromAssetLock` / `walletFundFromAssetLockExternal`.
///
/// `on_built` is the optional Kotlin `AssetLockBuiltBridge`; it is held as a
/// `GlobalRef` until the blocking FFI call has returned, so the trampoline
/// can never see a freed reference.
#[allow(clippy::too_many_arguments)]
fn fund_from_asset_lock(
    env: &mut JNIEnv,
    scope: FundRecipientScope,
    wallet_handle: jlong,
    amount_duffs: jlong,
    has_max_fee_duffs: jboolean,
    max_fee_duffs: jlong,
    account_index: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    rows: RecipientRows,
    recipients_blob: &JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
    on_built: &JObject,
) -> jbyteArray {
    // Reject sign errors at the boundary — negatives would otherwise
    // bit-cast to huge unsigned values on the FFI call.
    if amount_duffs <= 0 {
        throw_sdk_exception(env, 1, "amountDuffs must be positive");
        return ptr::null_mut();
    }
    // The fee ceiling as the FFI takes it: `u64::MAX` when Kotlin passes
    // none, the ceiling itself otherwise. A negative ceiling is refused, not
    // read as a huge one.
    let max_fee_duffs = if has_max_fee_duffs == 0 {
        u64::MAX
    } else {
        match u64::try_from(max_fee_duffs) {
            Ok(ceiling) => ceiling,
            Err(_) => {
                throw_sdk_exception(env, 1, "maxFeeDuffs must be non-negative");
                return ptr::null_mut();
            }
        }
    };
    if account_index < 0 {
        throw_sdk_exception(env, 1, "accountIndex must be non-negative");
        return ptr::null_mut();
    }
    if platform_account_index < 0 {
        throw_sdk_exception(env, 1, "platformAccountIndex must be non-negative");
        return ptr::null_mut();
    }

    let Some(recipients) = decode_recipients(env, rows, recipients_blob) else {
        return ptr::null_mut();
    };

    // Box the GlobalRef so the trampoline gets a stable `*const GlobalRef`.
    let built_global: Option<Box<GlobalRef>> = if on_built.is_null() {
        None
    } else {
        match env.new_global_ref(on_built) {
            Ok(g) => Some(Box::new(g)),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "NewGlobalRef(asset-lock-built bridge) failed");
                return ptr::null_mut();
            }
        }
    };
    let (built_fn, built_ctx): (platform_wallet_ffi::AssetLockBuiltFn, *mut c_void) =
        match built_global.as_ref() {
            Some(g) => (
                Some(asset_lock_built_trampoline),
                g.as_ref() as *const GlobalRef as *mut c_void,
            ),
            None => (None, ptr::null_mut()),
        };

    let out = match &recipients {
        DecodedRecipients::Fixed(entries) => {
            let ffi = fund_ffi_for(scope);
            run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
                ffi(
                    addr_handle,
                    amount_duffs as u64,
                    max_fee_duffs,
                    account_index as u32,
                    platform_account_index as u32,
                    entries.as_ptr(),
                    entries.len(),
                    // The fee strategy is derived Rust-side; these are ignored.
                    ptr::null(),
                    0,
                    signer_handle as *mut rs_sdk_ffi::SignerHandle,
                    core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                    changeset,
                    built_fn,
                    built_ctx,
                )
            })
        }
        DecodedRecipients::Typed(rows, evidence) => {
            // Borrows `rows`, which outlive the blocking call below.
            let entries = funding_destinations(rows);
            match evidence {
                None => {
                    let ffi = fund_typed_ffi_for(scope);
                    run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
                        ffi(
                            addr_handle,
                            amount_duffs as u64,
                            max_fee_duffs,
                            account_index as u32,
                            platform_account_index as u32,
                            entries.as_ptr(),
                            entries.len(),
                            signer_handle as *mut rs_sdk_ffi::SignerHandle,
                            core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                            changeset,
                            built_fn,
                            built_ctx,
                        )
                    })
                }
                Some(evidence) => {
                    let ffi = fund_typed_evidence_ffi_for(scope);
                    let mut out = WaitResultOut::wallet();
                    let slot = out.slot(evidence.wanted);
                    let changeset =
                        run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
                            ffi(
                                addr_handle,
                                amount_duffs as u64,
                                max_fee_duffs,
                                account_index as u32,
                                platform_account_index as u32,
                                entries.as_ptr(),
                                entries.len(),
                                signer_handle as *mut rs_sdk_ffi::SignerHandle,
                                core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                                changeset,
                                built_fn,
                                built_ctx,
                                slot,
                            )
                        });
                    // A failed funding leaves its exception pending, and
                    // `deliver` then hands back nothing.
                    out.deliver(env, evidence.wait_result_out);
                    changeset
                }
            }
        }
    };
    // The FFI can no longer fire the callback; release the bridge now.
    drop(built_global);
    out
}

/// Read a 32-byte wire-order txid and a vout into an `OutPointFFI`; throws and
/// returns `None` for a negative vout or a txid that is null or of another
/// length.
fn read_out_point(
    env: &mut JNIEnv,
    out_point_txid: &JByteArray,
    out_point_vout: jni::sys::jint,
) -> Option<platform_wallet_ffi::OutPointFFI> {
    // Reject sign errors at the boundary: a negative vout would otherwise
    // bit-cast to a huge u32 on the FFI call.
    let Ok(vout) = u32::try_from(out_point_vout) else {
        throw_sdk_exception(env, 1, "outPointVout must be non-negative");
        return None;
    };
    let txid = match env.convert_byte_array(out_point_txid) {
        Ok(txid) => txid,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "outPointTxid was null/invalid");
            return None;
        }
    };
    let Ok(txid) = <[u8; 32]>::try_from(txid) else {
        throw_sdk_exception(env, 1, "outPointTxid must be exactly 32 bytes");
        return None;
    };
    Some(platform_wallet_ffi::OutPointFFI { txid, vout })
}

/// Shared body of `walletResumeFundFromAssetLock` /
/// `walletResumeFundFromAssetLockExternal`.
#[allow(clippy::too_many_arguments)]
fn resume_fund_from_asset_lock(
    env: &mut JNIEnv,
    scope: FundRecipientScope,
    wallet_handle: jlong,
    out_point_txid: &JByteArray,
    out_point_vout: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    rows: RecipientRows,
    recipients_blob: &JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
) -> jbyteArray {
    let Some(out_point) = read_out_point(env, out_point_txid, out_point_vout) else {
        return ptr::null_mut();
    };
    // As for the vout: a negative index would bit-cast to a huge u32.
    if platform_account_index < 0 {
        throw_sdk_exception(env, 1, "platformAccountIndex must be non-negative");
        return ptr::null_mut();
    }

    let Some(recipients) = decode_recipients(env, rows, recipients_blob) else {
        return ptr::null_mut();
    };

    match &recipients {
        DecodedRecipients::Fixed(entries) => {
            let ffi = resume_ffi_for(scope);
            run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
                ffi(
                    addr_handle,
                    &out_point as *const platform_wallet_ffi::OutPointFFI,
                    platform_account_index as u32,
                    entries.as_ptr(),
                    entries.len(),
                    // The fee strategy is derived Rust-side; these are ignored.
                    ptr::null(),
                    0,
                    signer_handle as *mut rs_sdk_ffi::SignerHandle,
                    core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                    changeset,
                )
            })
        }
        DecodedRecipients::Typed(rows, evidence) => {
            // Borrows `rows`, which outlive the blocking call below.
            let entries = funding_destinations(rows);
            match evidence {
                None => {
                    let ffi = resume_typed_ffi_for(scope);
                    run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
                        ffi(
                            addr_handle,
                            &out_point as *const platform_wallet_ffi::OutPointFFI,
                            platform_account_index as u32,
                            entries.as_ptr(),
                            entries.len(),
                            signer_handle as *mut rs_sdk_ffi::SignerHandle,
                            core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                            changeset,
                        )
                    })
                }
                Some(evidence) => {
                    let ffi = resume_typed_evidence_ffi_for(scope);
                    let mut out = WaitResultOut::wallet();
                    let slot = out.slot(evidence.wanted);
                    let changeset =
                        run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
                            ffi(
                                addr_handle,
                                &out_point as *const platform_wallet_ffi::OutPointFFI,
                                platform_account_index as u32,
                                entries.as_ptr(),
                                entries.len(),
                                signer_handle as *mut rs_sdk_ffi::SignerHandle,
                                core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                                changeset,
                                slot,
                            )
                        });
                    // A failed resume leaves its exception pending, and
                    // `deliver` then hands back nothing.
                    out.deliver(env, evidence.wait_result_out);
                    changeset
                }
            }
        }
    }
}

/// Fund Platform addresses from a Core L1 asset lock built from the
/// wallet's balance, returning the resulting changeset (updated address
/// balances) as a `byte[]` blob.
///
/// Composite Rust call: resolve the transient platform-address wallet
/// handle (`platform_wallet_get_platform`), invoke
/// `platform_address_wallet_fund_from_asset_lock_signer`, then free the
/// changeset and destroy the transient handle. The `signerHandle` is the
/// platform-address per-input signer (`PlatformWalletManager.signerHandle`);
/// the `coreSignerHandle` is the manager's `MnemonicResolverHandle` for the
/// asset-lock's outer ST signature. No orchestration crosses this boundary
/// — the get/fund/free sequence is `ManagedPlatformAddressWallet`'s exact
/// shape kept on the Rust side.
///
/// Changeset blob layout (big-endian): `u32 rowCount` then per row
/// `u8 addressType, u8[20] hash, u64 balance`. See
/// [`decode_funding_recipients`] for the recipient blob layout.
///
/// The recipient rows name P2PKH addresses only, which protocol version 16
/// no longer credits; [`walletFundFromAssetLockTyped`] and its siblings take
/// recipients of any address type.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletFundFromAssetLock(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    amount_duffs: jlong,
    has_max_fee_duffs: jboolean,
    max_fee_duffs: jlong,
    account_index: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        fund_from_asset_lock(
            env,
            FundRecipientScope::Owned,
            wallet_handle,
            amount_duffs,
            has_max_fee_duffs,
            max_fee_duffs,
            account_index,
            platform_account_index,
            RecipientRows::Fixed,
            &recipients_blob,
            signer_handle,
            core_signer_handle,
            &JObject::null(),
        )
    })
}

/// Resume a stuck Platform-address asset-lock funding from an already-
/// tracked lock by outpoint. Sibling of [`walletFundFromAssetLock`]: same
/// get/fund/free composite, but calls
/// `platform_address_wallet_resume_fund_from_asset_lock_signer` with the
/// 32-byte little-endian `outPointTxid` + `outPointVout` instead of a fresh
/// amount. Returns the changeset blob (same layout).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletResumeFundFromAssetLock(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    out_point_txid: JByteArray,
    out_point_vout: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        resume_fund_from_asset_lock(
            env,
            FundRecipientScope::Owned,
            wallet_handle,
            &out_point_txid,
            out_point_vout,
            platform_account_index,
            RecipientRows::Fixed,
            &recipients_blob,
            signer_handle,
            core_signer_handle,
        )
    })
}

/// Pay a third party's Platform address from a Core L1 asset lock built
/// from the wallet's balance, keeping the remainder on one of the wallet's
/// own addresses. Sibling of [`walletFundFromAssetLock`] with the same
/// parameters and blob layouts; calls
/// `platform_address_wallet_fund_from_asset_lock_external_signer`, whose
/// pre-flight lets explicit-amount recipients be any P2PKH address while the
/// single remainder must still belong to `platformAccountIndex`.
///
/// The returned changeset holds only the wallet's own addresses (in
/// practice the remainder); the third party's credit has no local row.
///
/// `onAssetLockBuilt` is a Kotlin `AssetLockBuiltBridge` (or null). Rust calls
/// its `onAssetLockBuilt(byte[36])` at most once, with the new lock's raw
/// outpoint, before the lock is persisted or broadcast (see
/// [`asset_lock_built_trampoline`]). The wallet records the recipients with
/// the lock itself, so recovery does not depend on it: read them with
/// [`walletAssetLockPlatformAddressRecipients`] and resume with
/// [`walletResumeFundFromAssetLockToRecordedRecipients`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletFundFromAssetLockExternal(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    amount_duffs: jlong,
    has_max_fee_duffs: jboolean,
    max_fee_duffs: jlong,
    account_index: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
    on_asset_lock_built: JObject,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        fund_from_asset_lock(
            env,
            FundRecipientScope::External,
            wallet_handle,
            amount_duffs,
            has_max_fee_duffs,
            max_fee_duffs,
            account_index,
            platform_account_index,
            RecipientRows::Fixed,
            &recipients_blob,
            signer_handle,
            core_signer_handle,
            &on_asset_lock_built,
        )
    })
}

/// Resume a stuck external-recipient funding from an already-tracked lock by
/// outpoint. Sibling of [`walletResumeFundFromAssetLock`] (same parameters
/// and layouts) with the relaxed recipient rule of
/// [`walletFundFromAssetLockExternal`]; calls
/// `platform_address_wallet_resume_fund_from_asset_lock_external_signer`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletResumeFundFromAssetLockExternal(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    out_point_txid: JByteArray,
    out_point_vout: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        resume_fund_from_asset_lock(
            env,
            FundRecipientScope::External,
            wallet_handle,
            &out_point_txid,
            out_point_vout,
            platform_account_index,
            RecipientRows::Fixed,
            &recipients_blob,
            signer_handle,
            core_signer_handle,
        )
    })
}

/// [`walletFundFromAssetLock`] to recipients of any address type.
///
/// `recipientsBlob` (big-endian): `u32 rowCount` then per row
/// `u8 addressLen, u8[addressLen] address, u8 hasCredits (0/1), u64 credits`,
/// each address the storage bytes of a `PlatformAddress` (21 or 33 bytes).
/// The rows are framed here and decoded by
/// `platform_address_wallet_fund_from_asset_lock_signer_typed`, which
/// refuses a malformed address; the recipient rules (one remainder,
/// ownership, the types the wallet and the protocol accept) are
/// `platform-wallet`'s. Returns the changeset blob of
/// [`walletFundFromAssetLock`].
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletFundFromAssetLockTyped(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    amount_duffs: jlong,
    has_max_fee_duffs: jboolean,
    max_fee_duffs: jlong,
    account_index: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        fund_from_asset_lock(
            env,
            FundRecipientScope::Owned,
            wallet_handle,
            amount_duffs,
            has_max_fee_duffs,
            max_fee_duffs,
            account_index,
            platform_account_index,
            RecipientRows::Typed(Some(&wait_result_out)),
            &recipients_blob,
            signer_handle,
            core_signer_handle,
            &JObject::null(),
        )
    })
}

/// [`walletResumeFundFromAssetLock`] to recipients of any address type: the
/// recipient blob of [`walletFundFromAssetLockTyped`], decoded by
/// `platform_address_wallet_resume_fund_from_asset_lock_signer_typed`.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletResumeFundFromAssetLockTyped(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    out_point_txid: JByteArray,
    out_point_vout: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        resume_fund_from_asset_lock(
            env,
            FundRecipientScope::Owned,
            wallet_handle,
            &out_point_txid,
            out_point_vout,
            platform_account_index,
            RecipientRows::Typed(Some(&wait_result_out)),
            &recipients_blob,
            signer_handle,
            core_signer_handle,
        )
    })
}

/// [`walletFundFromAssetLockExternal`] to recipients of any address type:
/// the recipient blob of [`walletFundFromAssetLockTyped`], decoded by
/// `platform_address_wallet_fund_from_asset_lock_external_signer_typed`.
/// `onAssetLockBuilt` as on [`walletFundFromAssetLockExternal`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletFundFromAssetLockExternalTyped(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    amount_duffs: jlong,
    has_max_fee_duffs: jboolean,
    max_fee_duffs: jlong,
    account_index: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
    on_asset_lock_built: JObject,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        fund_from_asset_lock(
            env,
            FundRecipientScope::External,
            wallet_handle,
            amount_duffs,
            has_max_fee_duffs,
            max_fee_duffs,
            account_index,
            platform_account_index,
            RecipientRows::Typed(None),
            &recipients_blob,
            signer_handle,
            core_signer_handle,
            &on_asset_lock_built,
        )
    })
}

/// [`walletResumeFundFromAssetLockExternal`] to recipients of any address
/// type: the recipient blob of [`walletFundFromAssetLockTyped`], decoded by
/// `platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletResumeFundFromAssetLockExternalTyped(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    out_point_txid: JByteArray,
    out_point_vout: jni::sys::jint,
    platform_account_index: jni::sys::jint,
    recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        resume_fund_from_asset_lock(
            env,
            FundRecipientScope::External,
            wallet_handle,
            &out_point_txid,
            out_point_vout,
            platform_account_index,
            RecipientRows::Typed(None),
            &recipients_blob,
            signer_handle,
            core_signer_handle,
        )
    })
}

/// The rows of a tracked lock's recorded recipients as the typed funding rows
/// name them: each address's own storage bytes, 21 or 33 long, and its
/// explicit credits, or `None` for the remainder. `None` when a row claims
/// more address bytes than it holds.
fn recorded_recipient_rows(
    recipients: &[platform_wallet_ffi::AssetLockPlatformAddressRecipientFFI],
) -> Option<Vec<DestinationFundingRow>> {
    recipients
        .iter()
        .map(|recipient| {
            let address = recipient.address.get(..recipient.address_len as usize)?;
            Some((
                address.to_vec(),
                recipient.has_amount.then_some(recipient.amount_credits),
            ))
        })
        .collect()
}

/// The Platform addresses a tracked asset lock recorded when an external
/// Platform-address funding built it
/// (`platform_wallet_get_asset_lock_platform_address_recipients`), as the
/// recipient blob of [`walletFundFromAssetLockTyped`], in the order the wallet
/// stores them. Null when the lock records none or is not tracked.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletAssetLockPlatformAddressRecipients(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    out_point_txid: JByteArray,
    out_point_vout: jni::sys::jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(out_point) = read_out_point(env, &out_point_txid, out_point_vout) else {
            return ptr::null_mut();
        };
        let mut found = false;
        let mut recipients: *mut platform_wallet_ffi::AssetLockPlatformAddressRecipientFFI =
            ptr::null_mut();
        let mut count = 0usize;
        // SAFETY: every out-pointer is a live local for the call.
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_asset_lock_platform_address_recipients(
                wallet_handle as Handle,
                &out_point.txid,
                out_point.vout,
                &mut found,
                &mut recipients,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) || !found {
            return ptr::null_mut();
        }
        let rows = if recipients.is_null() {
            None
        } else {
            // SAFETY: the call succeeded, so `recipients` is an array of
            // `count` rows this function owns until it frees it below.
            recorded_recipient_rows(unsafe { std::slice::from_raw_parts(recipients, count) })
        };
        // SAFETY: the array the call returned, freed once and not read again.
        unsafe {
            platform_wallet_ffi::platform_wallet_free_asset_lock_platform_address_recipients(
                recipients, count,
            )
        };
        // A lock that records recipients it cannot name is a failed read,
        // never one that records none.
        let Some(rows) = rows else {
            throw_sdk_exception(
                env,
                99,
                "the asset lock's recorded recipients could not be read",
            );
            return ptr::null_mut();
        };
        env.byte_array_from_slice(&encode_destination_funding_rows(&rows))
            .map(|array| array.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Resume an interrupted external Platform-address funding to the recipients
/// its tracked lock recorded, without the host naming them
/// (`platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer`,
/// which decides which locks may be resumed). Returns the changeset blob of
/// [`walletResumeFundFromAssetLock`].
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletResumeFundFromAssetLockToRecordedRecipients(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    out_point_txid: JByteArray,
    out_point_vout: jni::sys::jint,
    signer_handle: jlong,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let Some(out_point) = read_out_point(env, &out_point_txid, out_point_vout) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let slot = evidence.slot(wanted);
        let changeset = run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer_with_wait_result(
                addr_handle,
                &out_point as *const platform_wallet_ffi::OutPointFFI,
                signer_handle as *mut rs_sdk_ffi::SignerHandle,
                core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                changeset,
                slot,
            )
        });
        // A failed resume leaves its exception pending, and `deliver` then
        // hands back nothing.
        evidence.deliver(env, &wait_result_out);
        changeset
    })
}

/// Whether the interrupted external Platform-address funding tracked at the
/// outpoint can no longer be paid
/// (`platform_address_wallet_external_funding_is_unpayable`). Asks the network
/// for its protocol version, so it blocks; submits nothing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletExternalFundingIsUnpayable(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    out_point_txid: JByteArray,
    out_point_vout: jni::sys::jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(out_point) = read_out_point(env, &out_point_txid, out_point_vout) else {
            return JNI_FALSE;
        };
        with_address_wallet(env, wallet_handle, JNI_FALSE, |env, addr_handle| {
            bool_read(env, |unpayable| unsafe {
                platform_wallet_ffi::platform_address_wallet_external_funding_is_unpayable(
                    addr_handle,
                    &out_point as *const platform_wallet_ffi::OutPointFFI,
                    unpayable,
                )
            })
        })
    })
}

/// Take back an external Platform-address funding the network can no longer
/// pay (`platform_address_wallet_refund_unpayable_external_funding_signer`,
/// which decides whether it may be). `confirmed_recipients_blob` holds the
/// recorded recipients the user confirmed will not be paid, the remainder
/// included, in the layout of [`walletFundFromAssetLockTyped`]; Rust checks
/// them against the lock. Returns the changeset blob of
/// [`walletResumeFundFromAssetLock`], empty after a refund: it lists P2PKH
/// addresses only.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
/// A refund retried after its record could not be stored sends nothing, and
/// its evidence has no steps.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletRefundUnpayableExternalFunding(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    out_point_txid: JByteArray,
    out_point_vout: jni::sys::jint,
    confirmed_recipients_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let Some(out_point) = read_out_point(env, &out_point_txid, out_point_vout) else {
            return ptr::null_mut();
        };
        let Some(rows) = decode_rows(
            env,
            &confirmed_recipients_blob,
            "confirmed recipients blob",
            parse_destination_funding_rows,
        ) else {
            return ptr::null_mut();
        };
        // Borrows `rows`, which outlive the blocking call below.
        let confirmed = funding_destinations(&rows);
        let mut evidence = WaitResultOut::wallet();
        let slot = evidence.slot(wanted);
        let changeset = run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
            platform_wallet_ffi::platform_address_wallet_refund_unpayable_external_funding_signer_with_wait_result(
                addr_handle,
                &out_point as *const platform_wallet_ffi::OutPointFFI,
                confirmed.as_ptr(),
                confirmed.len(),
                signer_handle as *mut rs_sdk_ffi::SignerHandle,
                core_signer_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                changeset,
                slot,
            )
        });
        // A failed refund leaves its exception pending, and `deliver` then
        // hands back nothing.
        evidence.deliver(env, &wait_result_out);
        changeset
    })
}

// ── Wallet-signed Platform-address credit movement (ADDR-02/04, #3923) ─
//
// Transfer / withdraw platform-address credits, signed by the wallet's
// platform-address signer (NOT an identity key). Each is a composite
// mirroring `walletFundFromAssetLock`: resolve the transient
// platform-address wallet handle (`platform_wallet_get_platform`), call the
// single Rust entry point, free the changeset, destroy the transient
// handle. Input selection is AUTO (null explicit inputs) and the fee
// strategy is left null (the FFI defaults to `[DeductFromInput(0)]`); Rust
// owns selection / balancing / nonces / signing — the exact shape Swift's
// rewritten `ManagedPlatformAddressWallet.transfer` / `.withdraw` performs.
// The Rust side polls the transition on an 8 MB-stack worker thread, so the
// GroveDB proof-verification recursion survives regardless of the JNI
// thread's stack; we call it synchronously here (Kotlin confines the call
// to `Dispatchers.IO`).

/// Transfer platform-address credits to [outputs] recipients, wallet-signed.
///
/// `outputs_blob` (big-endian): `u32 rowCount` then per row
/// `u8 addressType (0 P2PKH only), u8[20] hash, u64 credits`. Only P2PKH
/// (type 0) is honored on the way in (the FFI rejects P2SH). Returns the
/// resulting changeset blob (`u32 rowCount` then per row
/// `u8 addressType, u8[20] hash, u64 balance`).
///
/// `signer_handle` is the platform-address per-input `SignerHandle`
/// (`PlatformWalletManager.signerHandle`).
///
/// The output rows name P2PKH addresses only, which protocol version 16 no
/// longer credits; [`walletPlatformAddressTransferTyped`] takes outputs of
/// any address type.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletPlatformAddressTransfer(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jni::sys::jint,
    outputs_blob: JByteArray,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject a negative account index at the boundary — it would
        // otherwise bit-cast to a huge u32 on the FFI call.
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }

        let Some(outputs) = decode_credit_outputs(env, &outputs_blob) else {
            return ptr::null_mut();
        };

        let mut addr_handle: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_platform(
                wallet_handle as Handle,
                &mut addr_handle as *mut Handle,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let mut changeset = platform_wallet_ffi::PlatformAddressChangeSetFFI {
            updated: ptr::null_mut(),
            updated_count: 0,
        };
        let transfer_result = unsafe {
            platform_wallet_ffi::platform_address_wallet_transfer(
                addr_handle,
                account_index as u32,
                platform_wallet_ffi::InputSelectionType::Auto,
                ptr::null(),
                0,
                ptr::null(),
                0,
                outputs.as_ptr(),
                outputs.len(),
                ptr::null(),
                0,
                signer_handle as *mut rs_sdk_ffi::SignerHandle,
                &mut changeset as *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
            )
        };

        let out = if take_pwffi_error(env, transfer_result) {
            ptr::null_mut()
        } else {
            unsafe { paid_changeset(env, &changeset) }
        };

        let destroy_result =
            unsafe { platform_wallet_ffi::platform_address_wallet_destroy(addr_handle) };
        if !env.exception_check().unwrap_or(false) {
            let _ = take_pwffi_error(env, destroy_result);
        } else {
            unsafe { platform_wallet_ffi_result_free(&mut { destroy_result }) };
        }

        out
    })
}

/// [`walletPlatformAddressTransfer`] to recipients of any address type.
///
/// `outputs_blob` (big-endian): `u32 rowCount` then per row
/// `u8 addressLen, u8[addressLen] address, u64 credits`, each address the
/// storage bytes of a `PlatformAddress` (21 or 33 bytes). The rows are
/// framed here and decoded by `platform_address_wallet_transfer_typed`,
/// which refuses a malformed address or one named twice; which address
/// types may be credited is the wallet's and the protocol's decision (from
/// protocol version 16 not a P2PKH or P2SH one). AUTO input selection and
/// the default fee strategy, as on [`walletPlatformAddressTransfer`];
/// returns the same changeset blob.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletPlatformAddressTransferTyped(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jni::sys::jint,
    outputs_blob: JByteArray,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject a negative account index at the boundary: it would
        // otherwise bit-cast to a huge u32 on the FFI call.
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }
        let Some(rows) = decode_rows(
            env,
            &outputs_blob,
            "outputs blob",
            parse_destination_credit_rows,
        ) else {
            return ptr::null_mut();
        };
        // Borrows `rows`, which outlive the blocking call below.
        let outputs = credit_destinations(&rows);
        run_address_funding(env, wallet_handle, |addr_handle, changeset| unsafe {
            platform_wallet_ffi::platform_address_wallet_transfer_typed(
                addr_handle,
                account_index as u32,
                platform_wallet_ffi::InputSelectionType::Auto,
                ptr::null(),
                0,
                ptr::null(),
                0,
                outputs.as_ptr(),
                outputs.len(),
                ptr::null(),
                0,
                signer_handle as *mut rs_sdk_ffi::SignerHandle,
                changeset,
            )
        })
    })
}

/// Shared body of the AUTO and EXPLICIT platform-address withdrawal exports:
/// reject negative `jint`s (they would bit-cast to huge `u32`s), read the Core
/// address, open the wallet's platform-address handle, call
/// `platform_address_wallet_withdraw_to_address` and return the changeset
/// blob. `inputs` is `None` for AUTO selection and the decoded rows for
/// EXPLICIT. No fee strategy is passed, so the FFI applies its default
/// `DeductFromInput(0)`.
fn withdraw_platform_address_credits(
    env: &mut JNIEnv,
    wallet_handle: jlong,
    account_index: jni::sys::jint,
    inputs: Option<&[platform_wallet_ffi::ExplicitInputFFI]>,
    core_address: &JString,
    core_fee_per_byte: jni::sys::jint,
    signer_handle: jlong,
) -> jbyteArray {
    if account_index < 0 {
        throw_sdk_exception(env, 1, "accountIndex must be non-negative");
        return ptr::null_mut();
    }
    if core_fee_per_byte < 0 {
        throw_sdk_exception(env, 1, "coreFeePerByte must be non-negative");
        return ptr::null_mut();
    }
    let Some(core_address_c) = read_cstring_required(env, core_address, "core_address") else {
        return ptr::null_mut();
    };
    let (selection, inputs_ptr, inputs_len) = match inputs {
        None => (
            platform_wallet_ffi::InputSelectionType::Auto,
            ptr::null(),
            0,
        ),
        Some(rows) => (
            platform_wallet_ffi::InputSelectionType::Explicit,
            rows.as_ptr(),
            rows.len(),
        ),
    };

    let mut addr_handle: Handle = 0;
    let result = unsafe {
        platform_wallet_ffi::platform_wallet_get_platform(
            wallet_handle as Handle,
            &mut addr_handle as *mut Handle,
        )
    };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }

    let mut changeset = platform_wallet_ffi::PlatformAddressChangeSetFFI {
        updated: ptr::null_mut(),
        updated_count: 0,
    };
    let withdraw_result = unsafe {
        platform_wallet_ffi::platform_address_wallet_withdraw_to_address(
            addr_handle,
            account_index as u32,
            selection,
            inputs_ptr,
            inputs_len,
            ptr::null(),
            0,
            core_address_c.as_ptr(),
            core_fee_per_byte as u32,
            ptr::null(), // fee strategy: FFI default `DeductFromInput(0)`
            0,
            signer_handle as *mut rs_sdk_ffi::SignerHandle,
            &mut changeset as *mut platform_wallet_ffi::PlatformAddressChangeSetFFI,
        )
    };

    let out = if take_pwffi_error(env, withdraw_result) {
        ptr::null_mut()
    } else {
        unsafe { paid_changeset(env, &changeset) }
    };

    let destroy_result =
        unsafe { platform_wallet_ffi::platform_address_wallet_destroy(addr_handle) };
    if !env.exception_check().unwrap_or(false) {
        let _ = take_pwffi_error(env, destroy_result);
    } else {
        unsafe { platform_wallet_ffi_result_free(&mut { destroy_result }) };
    }

    out
}

/// Withdraw platform-address credits (full account balance, AUTO input
/// selection) to a Core L1 address, wallet-signed. The address is
/// network-checked Rust-side against the wallet's own network. Returns the
/// resulting changeset blob (same layout as [`walletPlatformAddressTransfer`]).
///
/// `core_address` is a base58 Core address; `core_fee_per_byte` must be a
/// Fibonacci-sequence value (DPP rejects non-Fibonacci rates). `signer_handle`
/// is the platform-address per-input `SignerHandle`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletPlatformAddressWithdraw(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jni::sys::jint,
    core_address: JString,
    core_fee_per_byte: jni::sys::jint,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        withdraw_platform_address_credits(
            env,
            wallet_handle,
            account_index,
            None,
            &core_address,
            core_fee_per_byte,
            signer_handle,
        )
    })
}

/// Decode the withdrawal-inputs blob into FFI rows.
///
/// The blob uses the shared credit-row format parsed by
/// [`crate::credits::parse_credit_rows`] (the same rows as the transfer
/// outputs blob): `u32 rowCount` then per row `u8 addressType, u8[20] hash,
/// u64 credits`, big-endian.
///
/// Only malformed framing and a set sign bit on `credits` (a negative Kotlin
/// `Long`, which would otherwise read as a huge `u64`) are rejected here.
/// Everything else is validated once by its owner: the address type and
/// duplicate addresses by `parse_explicit_inputs` in `rs-platform-wallet-ffi`,
/// an empty list by `rs-platform-wallet`, and the input count and minimum
/// input amount by `rs-dpp`. The messages never echo a hash or amount.
fn decode_withdrawal_inputs(
    bytes: &[u8],
) -> Result<Vec<platform_wallet_ffi::ExplicitInputFFI>, String> {
    let rows = parse_credit_rows(bytes, "withdrawal inputs blob")?;
    Ok(rows
        .into_iter()
        .map(
            |(address_type, hash, credits)| platform_wallet_ffi::ExplicitInputFFI {
                address: platform_wallet_ffi::PlatformAddressFFI { address_type, hash },
                balance: credits,
            },
        )
        .collect())
}

/// Withdraw exactly the listed amounts from the listed platform addresses
/// (EXPLICIT input selection) to a Core L1 address, wallet-signed. Port of
/// Swift's `ManagedPlatformAddressWallet.withdraw(accountIndex:coreAddress:
/// inputs:…)`; sibling of [`walletPlatformAddressWithdraw`], which withdraws
/// the full balance. `inputs_blob` is decoded by [`decode_withdrawal_inputs`].
///
/// The amount and fee semantics (gross input sum, Core fee, which input pays
/// the transition fee) are documented once, on the Kotlin
/// `ManagedPlatformWallet.withdrawCredits(coreAddress, inputs, …)`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletPlatformAddressWithdrawExplicit(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jni::sys::jint,
    inputs_blob: JByteArray,
    core_address: JString,
    core_fee_per_byte: jni::sys::jint,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if inputs_blob.is_null() {
            throw_sdk_exception(env, 1, "withdrawal inputs blob was null");
            return ptr::null_mut();
        }
        let blob_bytes = match env.convert_byte_array(&inputs_blob) {
            Ok(b) => b,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "withdrawal inputs blob was invalid");
                return ptr::null_mut();
            }
        };
        let inputs = match decode_withdrawal_inputs(&blob_bytes) {
            Ok(rows) => rows,
            Err(msg) => {
                throw_sdk_exception(env, 1, &msg);
                return ptr::null_mut();
            }
        };
        withdraw_platform_address_credits(
            env,
            wallet_handle,
            account_index,
            Some(&inputs),
            &core_address,
            core_fee_per_byte,
            signer_handle,
        )
    })
}

/// Preflight an AUTO withdrawal WITHOUT signing / broadcasting / consuming a
/// Core address. Returns a `long[3]` = `[canWithdraw (0/1), netWithdrawable,
/// estimatedFee]`; the figures are `0` when `canWithdraw == 0`. The "can't
/// fund" reason is a Success-coded message Rust-side (never thrown), so the
/// UI gates purely on the `canWithdraw` flag — the authoritative signal.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletPlatformAddressPreflightWithdrawal(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jni::sys::jint,
    core_fee_per_byte: jni::sys::jint,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject sign errors at the boundary — negatives would otherwise
        // bit-cast to huge u32s on the FFI call.
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }
        if core_fee_per_byte < 0 {
            throw_sdk_exception(env, 1, "coreFeePerByte must be non-negative");
            return ptr::null_mut();
        }

        let mut addr_handle: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_platform(
                wallet_handle as Handle,
                &mut addr_handle as *mut Handle,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let mut preflight = platform_wallet_ffi::WithdrawalPreflightFFI {
            can_withdraw: false,
            net_withdrawable: 0,
            estimated_fee: 0,
        };
        let preflight_result = unsafe {
            platform_wallet_ffi::platform_address_wallet_preflight_withdrawal(
                addr_handle,
                account_index as u32,
                core_fee_per_byte as u32,
                &mut preflight as *mut platform_wallet_ffi::WithdrawalPreflightFFI,
            )
        };

        // Every branch funnels into `out` so the transient handle is
        // destroyed unconditionally below — no early returns past this
        // point (they would leak `addr_handle`).
        let out = if take_pwffi_error(env, preflight_result) {
            ptr::null_mut()
        } else {
            let triple = [
                if preflight.can_withdraw { 1 } else { 0 },
                preflight.net_withdrawable as jlong,
                preflight.estimated_fee as jlong,
            ];
            match env.new_long_array(3) {
                Ok(arr) => {
                    if env.set_long_array_region(&arr, 0, &triple).is_err() {
                        ptr::null_mut()
                    } else {
                        arr.into_raw()
                    }
                }
                Err(_) => ptr::null_mut(),
            }
        };

        let destroy_result =
            unsafe { platform_wallet_ffi::platform_address_wallet_destroy(addr_handle) };
        if !env.exception_check().unwrap_or(false) {
            let _ = take_pwffi_error(env, destroy_result);
        } else {
            unsafe { platform_wallet_ffi_result_free(&mut { destroy_result }) };
        }

        out
    })
}

/// The version-locked minimum input / output amounts (credits) that gate the
/// platform-address transfer/withdraw UI, as a `long[2]` = `[minInput,
/// minOutput]`. Two getters folded into one composite (get-platform → read
/// both → destroy-handle) so the UI needs one JNI hop.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletPlatformAddressMinAmounts(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut addr_handle: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_platform(
                wallet_handle as Handle,
                &mut addr_handle as *mut Handle,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let mut min_input: u64 = 0;
        let mut min_output: u64 = 0;
        let input_result = unsafe {
            platform_wallet_ffi::platform_address_wallet_min_input_amount(
                addr_handle,
                &mut min_input as *mut u64,
            )
        };
        // Every branch funnels into `out` so the transient handle is
        // destroyed unconditionally below — no early returns past this
        // point (they would leak `addr_handle`).
        let out = if take_pwffi_error(env, input_result) {
            ptr::null_mut()
        } else {
            let output_result = unsafe {
                platform_wallet_ffi::platform_address_wallet_min_output_amount(
                    addr_handle,
                    &mut min_output as *mut u64,
                )
            };
            if take_pwffi_error(env, output_result) {
                ptr::null_mut()
            } else {
                let pair = [min_input as jlong, min_output as jlong];
                match env.new_long_array(2) {
                    Ok(arr) => {
                        if env.set_long_array_region(&arr, 0, &pair).is_err() {
                            ptr::null_mut()
                        } else {
                            arr.into_raw()
                        }
                    }
                    Err(_) => ptr::null_mut(),
                }
            }
        };

        let destroy_result =
            unsafe { platform_wallet_ffi::platform_address_wallet_destroy(addr_handle) };
        if !env.exception_check().unwrap_or(false) {
            let _ = take_pwffi_error(env, destroy_result);
        } else {
            unsafe { platform_wallet_ffi_result_free(&mut { destroy_result }) };
        }

        out
    })
}

/// Destroy a `PlatformWallet` handle (drops the manager's `Arc` clone).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletDestroy(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result =
            unsafe { platform_wallet_ffi::platform_wallet_destroy(wallet_handle as Handle) };
        let _ = take_pwffi_error(env, result);
    })
}

// ── Exports: sync lifecycle ───────────────────────────────────────────
//
// Each loop follows start / stop / is_running (bool out-param). They map
// 1:1 onto the platform-wallet-ffi entry points; no composites.

macro_rules! sync_start_stop {
    ($start_name:ident, $stop_name:ident, $running_name:ident, $ffi_start:path, $ffi_stop:path, $ffi_running:path) => {
        #[no_mangle]
        pub extern "system" fn $start_name(mut env: JNIEnv, _class: JClass, manager_handle: jlong) {
            guard(&mut env, (), |env| {
                let result = unsafe { $ffi_start(manager_handle as Handle) };
                let _ = take_pwffi_error(env, result);
            })
        }

        #[no_mangle]
        pub extern "system" fn $stop_name(mut env: JNIEnv, _class: JClass, manager_handle: jlong) {
            guard(&mut env, (), |env| {
                let result = unsafe { $ffi_stop(manager_handle as Handle) };
                let _ = take_pwffi_error(env, result);
            })
        }

        #[no_mangle]
        pub extern "system" fn $running_name(
            mut env: JNIEnv,
            _class: JClass,
            manager_handle: jlong,
        ) -> jboolean {
            guard(&mut env, JNI_FALSE, |env| {
                let mut running = false;
                let result =
                    unsafe { $ffi_running(manager_handle as Handle, &mut running as *mut bool) };
                if take_pwffi_error(env, result) {
                    return JNI_FALSE;
                }
                if running {
                    JNI_TRUE
                } else {
                    JNI_FALSE
                }
            })
        }
    };
}

sync_start_stop!(
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_platformAddressSyncStart,
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_platformAddressSyncStop,
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_platformAddressSyncIsRunning,
    platform_wallet_ffi::platform_wallet_manager_platform_address_sync_start,
    platform_wallet_ffi::platform_wallet_manager_platform_address_sync_stop,
    platform_wallet_ffi::platform_wallet_manager_platform_address_sync_is_running
);

/// Reset the platform-address (BLAST) sync state (#3959). Quiesces the sync loop (stops it,
/// leaves it restartable — does NOT auto-restart), then per wallet clears
/// the managed-account credit balances and the provider's watermark +
/// found/absent seed, preserving the durable address bijection. The next
/// start is therefore a full rescan. Mirrors Swift's
/// `PlatformWalletManager.resetPlatformAddressSyncState()`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_platformAddressSyncReset(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_platform_address_sync_reset(
                manager_handle as Handle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Run one platform-address (BLAST) sync pass across all registered wallets
/// now, independent of the background loop (never starts or stops it).
/// Blocks the calling thread for the pass; Kotlin wraps it in
/// `Dispatchers.IO`. Returns the pass's id, the one its sync events carry,
/// or `0` when no pass ran because one was already in flight. Mirrors
/// Swift's `PlatformWalletManager.syncPlatformAddressNow()`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_platformAddressSyncNow(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut pass_id: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_platform_address_sync_sync_now_with_pass_id(
                manager_handle as Handle,
                &mut pass_id,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        match jlong::try_from(pass_id) {
            Ok(pass_id) => pass_id,
            Err(_) => {
                throw_sdk_exception(
                    env,
                    1,
                    "the platform address sync pass id does not fit in a signed 64-bit value",
                );
                0
            }
        }
    })
}

/// Whether a platform-address sync pass is in flight right now (loop or
/// sync-now), as opposed to `platformAddressSyncIsRunning`, which reports
/// whether the background loop is alive. Mirrors Swift's
/// `PlatformWalletManager.isPlatformAddressSyncing()`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_platformAddressSyncIsSyncing(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let mut syncing = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_platform_address_sync_is_syncing(
                manager_handle as Handle,
                &mut syncing as *mut bool,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if syncing {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// Unix seconds of the last completed platform-address sync pass, or `0`
/// when none has run. Mirrors Swift's
/// `PlatformWalletManager.lastPlatformAddressSyncUnixSeconds()`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_platformAddressSyncLastSyncUnixSeconds(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut last_sync_unix: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_platform_address_sync_last_sync_unix_seconds(
                manager_handle as Handle,
                &mut last_sync_unix as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        jlong::try_from(last_sync_unix).unwrap_or(jlong::MAX)
    })
}

// ── Exports: state transition watch ───────────────────────────────────
//
// One export per `platform_wallet_manager_state_transition_watch_*` entry
// point; the watch and every rule of it live in platform-wallet.

/// The value a bool read wrote, or `JNI_FALSE` after throwing its failure.
fn bool_read(
    env: &mut JNIEnv,
    read: impl FnOnce(*mut bool) -> PlatformWalletFFIResult,
) -> jboolean {
    let mut value = false;
    if take_pwffi_error(env, read(&mut value)) {
        return JNI_FALSE;
    }
    if value {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// Whether the manager's state transition watch thread runs
/// (`platform_wallet_manager_state_transition_watch_is_running`). The
/// platform address and DashPay sync coordinators start it with their loops.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_stateTransitionWatchIsRunning(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        bool_read(env, |out| unsafe {
            platform_wallet_ffi::platform_wallet_manager_state_transition_watch_is_running(
                manager_handle as Handle,
                out,
            )
        })
    })
}

/// Whether a working stream covers at least one running sync coordinator
/// (`platform_wallet_manager_state_transition_watch_is_streaming`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_stateTransitionWatchIsStreaming(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        bool_read(env, |out| unsafe {
            platform_wallet_ffi::platform_wallet_manager_state_transition_watch_is_streaming(
                manager_handle as Handle,
                out,
            )
        })
    })
}

/// Stream the wallets' platform addresses too, or stop
/// (`platform_wallet_manager_state_transition_watch_set_stream_platform_addresses`).
/// Off by default; see that function for what streaming them reveals.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_stateTransitionWatchSetStreamPlatformAddresses(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    enabled: jboolean,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_state_transition_watch_set_stream_platform_addresses(
                manager_handle as Handle,
                enabled != JNI_FALSE,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Whether the wallets' platform addresses are streamed
/// (`platform_wallet_manager_state_transition_watch_streams_platform_addresses`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_stateTransitionWatchStreamsPlatformAddresses(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        bool_read(env, |out| unsafe {
            platform_wallet_ffi::platform_wallet_manager_state_transition_watch_streams_platform_addresses(
                manager_handle as Handle,
                out,
            )
        })
    })
}

sync_start_stop!(
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_identitySyncStart,
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_identitySyncStop,
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_identitySyncIsRunning,
    platform_wallet_ffi::platform_wallet_manager_identity_sync_start,
    platform_wallet_ffi::platform_wallet_manager_identity_sync_stop,
    platform_wallet_ffi::platform_wallet_manager_identity_sync_is_running
);

/// Add or replace the identity-token sync registry row for one identity:
/// `identity_id` is 32 bytes, `token_ids` is the watched token ids laid out
/// back to back (`32 * N` bytes, empty for none). The next sync pass reads
/// these balances and persists them through `onPersistTokenBalanceUpsert`.
/// Mirrors Swift's `PlatformWalletManager.registerIdentityForTokenSync`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_identitySyncRegisterIdentity(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    identity_id: JByteArray,
    token_ids: JByteArray,
) {
    guard(&mut env, (), |env| {
        let Some(identity) = read_named_id32(env, &identity_id, "identityId") else {
            return;
        };
        let tokens = match env.convert_byte_array(&token_ids) {
            Ok(bytes) => bytes,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "tokenIds byte[] was null/invalid");
                return;
            }
        };
        if tokens.len() % 32 != 0 {
            throw_sdk_exception(
                env,
                1,
                &format!(
                    "tokenIds must be a multiple of 32 bytes, got {}",
                    tokens.len()
                ),
            );
            return;
        }
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_identity_sync_register_identity(
                manager_handle as Handle,
                identity.as_ptr(),
                tokens.as_ptr(),
                tokens.len() / 32,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Run one identity-token sync pass across every registered identity,
/// blocking the calling thread until it completes. If a pass is already in
/// flight, waits for it to finish, then runs its own pass. Throws when no
/// pass ran because the manager is shutting down or the wait budget ran out.
/// Kotlin wraps it in `Dispatchers.IO`.
/// Mirrors Swift's `PlatformWalletManager.syncIdentityTokensNow()`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_identitySyncSyncNow(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_identity_sync_sync_now(
                manager_handle as Handle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Whether the manager has frozen a durable sync watermark this manager's
/// lifetime (dashpay/platform#4069). `true` means a persistence `store()`
/// was rejected — the one remaining fault trigger; the lossless persistence
/// channel cannot drop or lag events — so the affected wallet's persisted
/// `syncedHeight` is deliberately held behind the chain tip and a
/// rescan is pending on the next launch — the host should surface a hard
/// "verification failed / rescan pending" state rather than leave the fault
/// in the error logs. Latches for this manager instance's lifetime (a
/// destroyed-and-recreated manager starts unlatched). Backs
/// `PlatformWalletManager.syncFaultDetected()`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_syncFaultDetected(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let mut detected = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_sync_fault_detected(
                manager_handle as Handle,
                &mut detected as *mut bool,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if detected {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

#[cfg(feature = "shielded")]
sync_start_stop!(
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_shieldedSyncStart,
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_shieldedSyncStop,
    Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_shieldedSyncIsRunning,
    platform_wallet_ffi::platform_wallet_manager_shielded_sync_start,
    platform_wallet_ffi::platform_wallet_manager_shielded_sync_stop,
    platform_wallet_ffi::platform_wallet_manager_shielded_sync_is_running
);

/// Whether a shielded sync **pass is in flight right now** — distinct from
/// `shieldedSyncIsRunning` (which reports whether the background *loop* is
/// alive, and stays `true` for the loop's whole lifetime, including while it
/// sleeps between passes). The Kotlin `ShieldedService` polls THIS to drive
/// its `isSyncing` mirror, mirroring Swift's `isShieldedSyncing()` poll. Backs
/// `PlatformWalletManager.isShieldedSyncing()`.
#[cfg(feature = "shielded")]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_shieldedSyncIsSyncing(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let mut syncing = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_sync_is_syncing(
                manager_handle as Handle,
                &mut syncing as *mut bool,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if syncing {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// Configure the network-scoped shielded coordinator — opens (or creates)
/// the per-network commitment-tree SQLite file at `db_path` that every
/// subsequent `shieldedBind` on this manager reuses. Idempotent at the
/// path level (same path no-ops; a different path throws — the SQLite
/// handle can't be repointed mid-flight). Mirrors Swift's
/// `PlatformWalletManager.configureShielded(dbPath:)`.
#[cfg(feature = "shielded")]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_shieldedConfigure(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    db_path: JString,
) {
    guard(&mut env, (), |env| {
        // db_path is required (read_cstring_required rejects null / empty).
        let Some(db_path_c) = read_cstring_required(env, &db_path, "db_path") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_configure_shielded(
                manager_handle as Handle,
                db_path_c.as_ptr(),
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Derive Orchard keys for `walletId` via the SDK-level mnemonic resolver
/// and register the resulting ZIP-32 accounts on the network-scoped
/// shielded coordinator. `accounts` is a JVM `int[]` of account indices
/// (1..=64 entries, all non-negative; the FFI enforces the same length
/// bounds). Idempotent: a second call replaces the previous binding for
/// the same wallet. Requires a prior `shieldedConfigure` on this manager
/// (the FFI throws `ErrorWalletOperation` otherwise). Mirrors Swift's
/// `PlatformWalletManager.bindShielded(walletId:resolver:accounts:)`.
#[cfg(feature = "shielded")]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_shieldedBind(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    accounts: jni::objects::JIntArray,
) {
    guard(&mut env, (), |env| {
        let Some(id) = read_id32(env, &wallet_id) else {
            return;
        };
        if resolver_handle == 0 {
            throw_sdk_exception(env, 1, "resolver handle is 0");
            return;
        }
        // Read the accounts (a JVM int[] → Vec<u32>); jni 0.21 has no
        // `convert_int_array`, so read the length then the region into an
        // owned buffer.
        if accounts.is_null() {
            throw_sdk_exception(env, 1, "accounts int[] was null");
            return;
        }
        let len = match env.get_array_length(&accounts) {
            Ok(l) => l as usize,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "accounts int[] was invalid");
                return;
            }
        };
        if len == 0 || len > 64 {
            throw_sdk_exception(
                env,
                1,
                &format!("accounts must have 1..=64 entries, got {len}"),
            );
            return;
        }
        let mut buf = vec![0i32; len];
        if env.get_int_array_region(&accounts, 0, &mut buf).is_err() {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "accounts int[] read failed");
            return;
        }
        // Reject negative entries before the sign-losing cast — a negative
        // int would otherwise bit-cast to a bogus huge u32 account index.
        if buf.iter().any(|&i| i < 0) {
            throw_sdk_exception(env, 1, "accounts must be non-negative");
            return;
        }
        let accounts_u32: Vec<u32> = buf.into_iter().map(|i| i as u32).collect();

        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_bind_shielded(
                manager_handle as Handle,
                id.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                accounts_u32.as_ptr(),
                accounts_u32.len(),
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Set the background shielded sync interval in seconds. Rejects
/// non-positive values at the boundary (a negative jlong would otherwise
/// bit-cast to a huge u64). Mirrors Swift's
/// `PlatformWalletManager.setShieldedSyncInterval(seconds:)`.
#[cfg(feature = "shielded")]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_shieldedSyncSetInterval(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    interval_seconds: jlong,
) {
    guard(&mut env, (), |env| {
        if interval_seconds <= 0 {
            throw_sdk_exception(env, 1, "intervalSeconds must be positive");
            return;
        }
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_sync_set_interval(
                manager_handle as Handle,
                interval_seconds as u64,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Restart sync for a wallet: Core filters from its birth height, Platform
/// address balances with a full scan, the shielded pools from their first
/// note. Deletes nothing, on either side. Mirrors Swift's
/// `PlatformWalletManager.resyncWallet(walletId:)`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_resyncWallet(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) {
    guard(&mut env, (), |env| {
        let Some(id) = read_id32(env, &wallet_id) else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_resync_wallet(
                manager_handle as Handle,
                id.as_ptr(),
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Run one forced shielded sync pass across all registered wallets — the
/// user-initiated "Sync Now" entry point (`force=true` on the Rust side
/// bypasses the caught-up cooldown). Blocks the calling thread for the
/// pass; Kotlin wraps it in `Dispatchers.IO`. Mirrors Swift's
/// `PlatformWalletManager.syncShieldedNow()`.
#[cfg(feature = "shielded")]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_shieldedSyncNow(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_sync_sync_now(
                manager_handle as Handle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Start the Core SPV client. Flattened form of
/// `platform_wallet_manager_spv_start` — the FFI takes 11 discrete
/// parameters (no config struct), so we take the same flat set here:
///
/// - `data_dir`: SPV storage directory (required, non-empty).
/// - `network`: `Network.ffiValue`.
/// - `user_agent`: optional; JVM null → FFI null (default user agent).
/// - `peers`: `String[]` of `host:port` seeds (may be empty).
/// - `restrict_to_configured_peers`: connect ONLY to `peers` when true.
/// - `start_from_height`: 0 = genesis / checkpoint default.
/// - `devnet_name`: required iff `network == Devnet`, JVM null otherwise.
/// - `llmq_devnet_size` / `llmq_devnet_threshold`: devnet LLMQ override;
///   both 0 = no override. The FFI validates the pairing + devnet scoping
///   and throws `ErrorInvalidParameter` on a mismatch.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_spvStart(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    data_dir: JString,
    network: jni::sys::jint,
    user_agent: JString,
    peers: JObjectArray,
    restrict_to_configured_peers: jboolean,
    start_from_height: jni::sys::jint,
    devnet_name: JString,
    llmq_devnet_size: jni::sys::jint,
    llmq_devnet_threshold: jni::sys::jint,
) {
    guard(&mut env, (), |env| {
        // Reject sign errors at the boundary — negatives would otherwise
        // bit-cast to huge u32s on the FFI call.
        if start_from_height < 0 {
            throw_sdk_exception(env, 1, "startFromHeight must be non-negative");
            return;
        }
        if llmq_devnet_size < 0 {
            throw_sdk_exception(env, 1, "llmqDevnetSize must be non-negative");
            return;
        }
        if llmq_devnet_threshold < 0 {
            throw_sdk_exception(env, 1, "llmqDevnetThreshold must be non-negative");
            return;
        }

        // data_dir is required.
        let Some(data_dir_c) = read_cstring_required(env, &data_dir, "data_dir") else {
            return;
        };
        // Optional strings: JVM null → Rust None (null C ptr).
        let Ok(user_agent_c) = read_cstring_opt(env, &user_agent, "user_agent") else {
            return;
        };
        let Ok(devnet_name_c) = read_cstring_opt(env, &devnet_name, "devnet_name") else {
            return;
        };

        // Peers: String[] → Vec<CString> → Vec<*const c_char>. The CStrings
        // must outlive the FFI call, so keep them alive alongside the ptr vec.
        // `_peer_cstrings` owns the peer buffers `peer_ptrs` references; the
        // leading underscore keeps it live to end-of-scope without a warning.
        let (_peer_cstrings, peer_ptrs) = match read_cstring_array(env, &peers) {
            Ok(v) => v,
            Err(_) => {
                // A pending JVM error (out of memory) is the caller's to
                // see as it is; anything else is a bad argument.
                if !env.exception_check().unwrap_or(false) {
                    throw_sdk_exception(env, 1, "peers array was null/invalid");
                }
                return;
            }
        };
        let ua_ptr = user_agent_c.as_ref().map_or(ptr::null(), |c| c.as_ptr());
        let dn_ptr = devnet_name_c.as_ref().map_or(ptr::null(), |c| c.as_ptr());
        let peers_ptr = if peer_ptrs.is_empty() {
            ptr::null()
        } else {
            peer_ptrs.as_ptr()
        };

        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_spv_start(
                manager_handle as Handle,
                data_dir_c.as_ptr(),
                ffi_network(network),
                ua_ptr,
                peers_ptr,
                peer_ptrs.len(),
                restrict_to_configured_peers == JNI_TRUE,
                start_from_height as u32,
                dn_ptr,
                llmq_devnet_size as u32,
                llmq_devnet_threshold as u32,
            )
        };
        // `_peer_cstrings` / `user_agent_c` / `devnet_name_c` / `data_dir_c`
        // own the memory the pointers referenced; they stay in scope through
        // the FFI call above and are dropped at the end of this closure.
        let _ = take_pwffi_error(env, result);
    })
}

/// Poll the SPV sync progress. Fills two caller-allocated arrays with the
/// flattened `FFISpvSyncProgress`:
///
/// - `out_longs` (`long[17]`): `[overallState, hasHeaders, headersState,
///   headersCurrent, headersTarget, hasFilterHeaders, filterHeadersState,
///   filterHeadersCurrent, filterHeadersTarget, hasFilters, filtersState,
///   filtersCurrent, filtersTarget, hasMasternodes, masternodesState,
///   masternodesCurrent, masternodesTarget]` (bools as 0/1).
/// - `out_percentages` (`double[5]`): `[overall, headers, filterHeaders,
///   filters, masternodes]`.
///
/// Both arrays are written in full on success. `SyncState` u32 constants:
/// 0=WaitForEvents, 1=WaitingForConnections, 2=Syncing, 3=Synced, 4=Error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_spvSyncProgress(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    out_longs: jlongArray,
    out_percentages: jdoubleArray,
) {
    guard(&mut env, (), |env| {
        let mut p = platform_wallet_ffi::spv::FFISpvSyncProgress::default();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_sync_progress(
                manager_handle as Handle,
                &mut p as *mut platform_wallet_ffi::spv::FFISpvSyncProgress,
            )
        };
        if take_pwffi_error(env, result) {
            return;
        }
        let longs: [jlong; 17] = [
            p.overall_state as jlong,
            p.has_headers as jlong,
            p.headers_state as jlong,
            p.headers_current as jlong,
            p.headers_target as jlong,
            p.has_filter_headers as jlong,
            p.filter_headers_state as jlong,
            p.filter_headers_current as jlong,
            p.filter_headers_target as jlong,
            p.has_filters as jlong,
            p.filters_state as jlong,
            p.filters_current as jlong,
            p.filters_target as jlong,
            p.has_masternodes as jlong,
            p.masternodes_state as jlong,
            p.masternodes_current as jlong,
            p.masternodes_target as jlong,
        ];
        let percents: [f64; 5] = [
            p.overall_percentage,
            p.headers_percentage,
            p.filter_headers_percentage,
            p.filters_percentage,
            p.masternodes_percentage,
        ];
        // SAFETY: the arrays are Kotlin-allocated LongArray(17) / DoubleArray(5).
        if !out_longs.is_null() {
            let out_longs = unsafe { jni::objects::JLongArray::from_raw(out_longs) };
            let _ = env.set_long_array_region(&out_longs, 0, &longs);
        }
        if !out_percentages.is_null() {
            let out_percentages = unsafe { jni::objects::JDoubleArray::from_raw(out_percentages) };
            let _ = env.set_double_array_region(&out_percentages, 0, &percents);
        }
    })
}

/// The unix-seconds block time of the SPV header tip, or 0 when the client
/// isn't running / no headers stored. A stale value across polls means the
/// chain has stalled (Swift's `currentSpvTipBlockTime`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_spvTipUnixSeconds(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut secs: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_spv_tip_unix_seconds(
                manager_handle as Handle,
                &mut secs as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        secs as jlong
    })
}

/// Rewind a loaded wallet's in-memory compact-filter checkpoint. Equal or
/// forward heights are successful no-ops in the shared implementation; the
/// rewind is non-durable and must be reissued after process death.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_spvRescanFilters(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    from_height: jint,
) {
    guard(&mut env, (), |env| {
        if from_height < 0 {
            throw_sdk_exception(env, 1, "fromHeight must be non-negative");
            return;
        }
        let Some(wallet_id) = read_id32(env, &wallet_id) else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_spv_rescan_filters(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                from_height as u32,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Clear all persisted SPV storage (headers, filters, state).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_spvClearStorage(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_spv_clear_storage(manager_handle as Handle)
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// SPV `is_running`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_spvIsRunning(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let mut running = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_spv_is_running(
                manager_handle as Handle,
                &mut running as *mut bool,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if running {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_spvStop(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_spv_stop(manager_handle as Handle)
        };
        let _ = take_pwffi_error(env, result);
    })
}

// ── Shared helpers ────────────────────────────────────────────────────

/// Map the Kotlin `Network.ffiValue` int (0=Mainnet,1=Testnet,2=Devnet,
/// 3=Regtest) to `FFINetwork`.
fn ffi_network(value: jni::sys::jint) -> FFINetwork {
    match value {
        0 => FFINetwork::Mainnet,
        2 => FFINetwork::Devnet,
        3 => FFINetwork::Regtest,
        _ => FFINetwork::Testnet,
    }
}

/// Map the Kotlin core account-type int (0 BIP44, 1 BIP32, 2 CoinJoin,
/// 3 AllSpendable) to `CoreAccountTypeFFI`. Returns `None` for an
/// out-of-range / negative value so the caller can throw
/// `ErrorInvalidParameter` rather than bit-casting into an undefined
/// discriminant.
///
/// 3 is the pooled selector (BIP44 + BIP32 + every DashPay receiving account,
/// change to BIP44) and is the default for sends; the single-account APIs
/// (gap limits, per-account UTXO listing) reject it with
/// `ErrorInvalidParameter` since they address exactly one account.
fn core_account_type(value: jni::sys::jint) -> Option<platform_wallet_ffi::CoreAccountTypeFFI> {
    match value {
        0 => Some(platform_wallet_ffi::CoreAccountTypeFFI::BIP44),
        1 => Some(platform_wallet_ffi::CoreAccountTypeFFI::BIP32),
        2 => Some(platform_wallet_ffi::CoreAccountTypeFFI::CoinJoin),
        3 => Some(platform_wallet_ffi::CoreAccountTypeFFI::AllSpendable),
        _ => None,
    }
}

/// Map the Kotlin selection-strategy int (0 SmallestFirst, 1 LargestFirst,
/// 2 BranchAndBound, 3 OptimalConsolidation, 4 Random, 5 All) to
/// `CoreSelectionStrategyFFI`. Returns `None` for an out-of-range value.
fn core_selection_strategy(
    value: jni::sys::jint,
) -> Option<platform_wallet_ffi::CoreSelectionStrategyFFI> {
    match value {
        0 => Some(platform_wallet_ffi::CoreSelectionStrategyFFI::SmallestFirst),
        1 => Some(platform_wallet_ffi::CoreSelectionStrategyFFI::LargestFirst),
        2 => Some(platform_wallet_ffi::CoreSelectionStrategyFFI::BranchAndBound),
        3 => Some(platform_wallet_ffi::CoreSelectionStrategyFFI::OptimalConsolidation),
        4 => Some(platform_wallet_ffi::CoreSelectionStrategyFFI::Random),
        5 => Some(platform_wallet_ffi::CoreSelectionStrategyFFI::All),
        _ => None,
    }
}

// ── TXO-store reconcile ───────────────────────────────────────────────
//
// Each export bridges exactly ONE platform-wallet call over the reconcile
// policy in `platform_wallet::manager::txo_reconcile`: the schedule
// (`platform_wallet_manager_txo_reconcile_due_wallets`), the start gate and
// its release (`…_txo_reconcile_begin` / `…_finish`), the held heal page
// (`platform_wallet_txo_reconcile_heal_page`), the held spend verdicts
// (`platform_wallet_txo_reconcile_classify_outpoints`), the release of the
// engine guard either is held under (`…_held_verdicts_free`), the two
// applied reports (`…_heal_page_applied` / `…_classify_page_applied`) and
// the stale-page retry (`platform_wallet_txo_reconcile_retry_stale_page`).
// The cadence, the gates, the heal verdicts, every classification rule, the
// page budget and where a run resumes live there. Nothing here decides
// anything; it moves values and serde-shaped JSON in and out.

/// The account tuple that owns one inventory row — the raw `AccountSpecFFI`
/// tag layout minus the xpub, in the field names the Kotlin `EngineUtxoRow`
/// and `PlatformWalletPersistenceHandler.fetchAccount` resolve a Room
/// account by. The DashPay identity halves are emitted only when set
/// (all-zero on every non-DashPay account); the Kotlin side defaults them.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UtxoAccountTuple {
    type_tag: u8,
    standard_tag: u8,
    index: u32,
    registration_index: u32,
    key_class: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_identity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    friend_identity_id: Option<String>,
}

impl UtxoAccountTuple {
    fn from_entry(e: &platform_wallet_ffi::WalletUtxoEntryFFI) -> Self {
        let identity = |id: &[u8; 32]| (*id != [0u8; 32]).then(|| hex::encode(id));
        UtxoAccountTuple {
            type_tag: e.type_tag as u8,
            standard_tag: e.standard_tag as u8,
            index: e.index,
            registration_index: e.registration_index,
            key_class: e.key_class,
            user_identity_id: identity(&e.user_identity_id),
            friend_identity_id: identity(&e.friend_identity_id),
        }
    }
}

/// 32 bytes from their hex form, or `None` when it is not exactly that.
fn hex32(s: &str) -> Option<[u8; 32]> {
    hex::decode(s).ok()?.try_into().ok()
}

/// One row of a heal page — the typed contract the Kotlin `EngineUtxoRow`
/// decodes, strictly (an unknown or missing key throws there rather than
/// healing a defaulted row). `txid` is lower hex in the same byte order the
/// changeset path hands Kotlin, so hex→bytes reproduces the `txos.txid`
/// blob; `address` is the engine's own Base58Check rendering, empty when
/// the script has no address form; `healVerdict` is the engine's
/// `TXO_HEAL_VERDICT_*` for the row, the only thing that says whether the
/// store may heal it in.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct UtxoPageRow {
    #[serde(flatten)]
    account: UtxoAccountTuple,
    txid: String,
    vout: u32,
    amount: u64,
    address: String,
    script_hex: String,
    height: u32,
    is_confirmed: bool,
    is_instantlocked: bool,
    is_coinbase: bool,
    is_locked: bool,
    heal_verdict: u8,
}

impl UtxoPageRow {
    /// The row for one heal-page entry, carrying the engine's own address,
    /// flags and verdict, or `None` when the entry's script is a null
    /// pointer with a non-zero length: healing that row with an empty
    /// script would store a coin nothing can spend.
    ///
    /// # Safety
    ///
    /// `r.utxo.address` must be null or a valid NUL-terminated string, and
    /// `r.utxo.script_pubkey` null or valid for `r.utxo.script_pubkey_len`
    /// bytes — the heal page's contract for every row it returns.
    unsafe fn from_heal_row(r: &platform_wallet_ffi::TxoHealRowFFI) -> Option<Self> {
        let e = &r.utxo;
        if e.script_pubkey.is_null() && e.script_pubkey_len > 0 {
            return None;
        }
        let script = slice_or_empty(e.script_pubkey, e.script_pubkey_len);
        // Never null per the accessor's contract; treated as empty if it
        // ever is (the engine's verdict on such a row is `invalid`).
        let address = cstr_opt(e.address).unwrap_or_default();
        Some(UtxoPageRow {
            account: UtxoAccountTuple::from_entry(e),
            txid: hex::encode(e.outpoint.txid),
            vout: e.outpoint.vout,
            amount: e.value_duffs,
            address,
            script_hex: hex::encode(script),
            height: e.height,
            is_confirmed: e.is_confirmed,
            is_instantlocked: e.is_instantlocked,
            is_coinbase: e.is_coinbase,
            is_locked: e.is_locked,
            heal_verdict: r.verdict,
        })
    }
}

/// One heal page: the rows, whether more pages follow, and whether the run
/// had already used its page budget, in which case nothing was read. The
/// run keeps its own place in the inventory, so the page carries no
/// cursor. The Kotlin `EngineUtxoPage` requires all three keys.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct UtxoPage {
    utxos: Vec<UtxoPageRow>,
    has_more: bool,
    budget_spent: bool,
}

impl UtxoPage {
    /// The page for `utxos`. `has_more` is the engine's, which is already
    /// false on an empty page.
    fn new(utxos: Vec<UtxoPageRow>, has_more: bool) -> Self {
        UtxoPage {
            utxos,
            has_more,
            budget_spent: false,
        }
    }

    /// No page: the run had used its budget.
    fn budget_spent() -> Self {
        UtxoPage {
            utxos: Vec::new(),
            has_more: false,
            budget_spent: true,
        }
    }
}

/// One store row the host asks the engine to classify: the account the
/// STORE files the coin under, the outpoint, and the script the store
/// recorded. The engine checks that claim against its own pools rather
/// than trusting it, which is why the tuple and script travel with every
/// query instead of the outpoint alone.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutpointQuery {
    #[serde(flatten)]
    account: UtxoAccountTuple,
    txid: String,
    vout: u32,
    script_hex: String,
}

impl OutpointQuery {
    /// The FFI query for this row and the script bytes it must point at.
    /// The script pointer is left null: the caller fills it once the
    /// owned scripts have stopped moving. The error names the malformed
    /// field, as the SDK exception the batch fails with.
    fn to_ffi(
        &self,
    ) -> Result<(platform_wallet_ffi::OutpointOwnershipQueryFFI, Vec<u8>), &'static str> {
        // An absent identity half is all-zero; a present one this layer did
        // not emit (malformed hex) fails the batch.
        let identity = |hex_id: &Option<String>| match hex_id {
            None => Some([0u8; 32]),
            Some(h) => hex32(h),
        };
        const MALFORMED_IDENTITY: &str = "outpoint query carries a malformed identity id";
        let user_identity_id =
            identity(&self.account.user_identity_id).ok_or(MALFORMED_IDENTITY)?;
        let friend_identity_id =
            identity(&self.account.friend_identity_id).ok_or(MALFORMED_IDENTITY)?;
        let txid = hex32(&self.txid).ok_or("outpoint query carries a malformed txid")?;
        let script = hex::decode(&self.script_hex)
            .map_err(|_| "outpoint query carries a malformed script")?;
        let query = platform_wallet_ffi::OutpointOwnershipQueryFFI {
            type_tag: self.account.type_tag,
            standard_tag: self.account.standard_tag,
            index: self.account.index,
            registration_index: self.account.registration_index,
            key_class: self.account.key_class,
            user_identity_id,
            friend_identity_id,
            outpoint: platform_wallet_ffi::OutPointFFI {
                txid,
                vout: self.vout,
            },
            script_pubkey: ptr::null(),
            script_pubkey_len: 0,
        };
        Ok((query, script))
    }
}

/// The wallets whose TXO-store reconcile is due now, as a flat `byte[]` of
/// concatenated 32-byte ids. Bridges
/// `platform_wallet_manager_txo_reconcile_due_wallets`: the steady-state
/// edge and the cadence live there. Reporting a wallet consumes none of its
/// cadence, so one the host skips is reported again. Called on every SPV
/// progress poll, running or not. Backs `PlatformWalletManager`'s progress
/// poll.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletManagerTxoReconcileDueWallets(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut out = IdentifierArray {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_txo_reconcile_due_wallets(
                manager_handle as Handle,
                &mut out as *mut IdentifierArray,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        identifier_array_to_flat(env, out)
    })
}

/// Claim one wallet for a TXO-store reconcile run and check that it may
/// start. Returns `TXO_RECONCILE_GATE_RUN` (0) or a `TXO_RECONCILE_SKIP_*`
/// reason; on 0 the claim holds until `walletManagerTxoReconcileFinish`.
/// The claim keeps the scan tip the run is measured against; the host
/// never sees it. Bridges
/// `platform_wallet_manager_txo_reconcile_begin`, where every gate lives.
///
/// On 0 `outStart[0]` is where the run starts, a `TXO_RECONCILE_START_*`
/// (0 a new cycle at the heal pass, 1 the heal pass where the last run
/// stopped, 2 the classify pass), and for 2 `outStoreAfter[0]` is the
/// store cursor to start after, as the host handed it to
/// `walletManagerTxoReconcileClassifyPageApplied` (empty: the first row);
/// otherwise it is null. The out-arrays are checked before the claim is
/// taken, and a claim this export could not hand to Kotlin is released
/// before it returns.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletManagerTxoReconcileBegin(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    out_start: jni::sys::jintArray,
    out_store_after: jni::sys::jobjectArray,
) -> jint {
    guard(&mut env, -1, |env| {
        let Some(wid) = read_id32(env, &wallet_id) else {
            return -1;
        };
        const OUTS: &str = "outStart must be an IntArray(1), outStoreAfter an Array<ByteArray?>(1)";
        if out_start.is_null() || out_store_after.is_null() {
            throw_sdk_exception(env, 1, OUTS);
            return -1;
        }
        // SAFETY: non-null arrays from the Kotlin caller.
        let out_start = unsafe { jni::objects::JIntArray::from_raw(out_start) };
        let out_store_after = unsafe { JObjectArray::from_raw(out_store_after) };
        // Checked before the claim is taken: a wrong-sized array would
        // otherwise fail a write below with the wallet already claimed.
        if !has_out_slot(env.get_array_length(&out_start))
            || !has_out_slot(env.get_array_length(&out_store_after))
        {
            throw_sdk_exception(env, 1, OUTS);
            return -1;
        }
        let mut gate = 0u8;
        let mut start = platform_wallet_ffi::TXO_RECONCILE_START_HEAL;
        let mut store_after = [0u8; platform_wallet_ffi::TXO_RECONCILE_STORE_CURSOR_MAX];
        let mut store_after_len = 0usize;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_txo_reconcile_begin(
                manager_handle as Handle,
                wid.as_ptr(),
                &mut gate as *mut u8,
                &mut start as *mut u8,
                store_after.as_mut_ptr(),
                &mut store_after_len as *mut usize,
            )
        };
        if take_pwffi_error(env, result) {
            return -1;
        }
        if gate != platform_wallet_ffi::TXO_RECONCILE_GATE_RUN {
            // A skip holds no claim.
            return jint::from(gate);
        }
        // Kotlin releases the claim only after a RUN reaches it. Until then
        // every exit — a failed write, a panic `guard` catches — finishes
        // the run as one that did not go ahead. The finish resolves the
        // manager in the native handle registry, which is safe here: begin
        // holds no engine guard, so this cannot join the registry/engine
        // lock cycle a held-verdicts release must stay out of.
        let claim = UntilHandedOver::new(move || unsafe {
            let _ = platform_wallet_ffi::platform_wallet_manager_txo_reconcile_finish(
                manager_handle as Handle,
                wid.as_ptr(),
                platform_wallet_ffi::TXO_RECONCILE_FINISH_NOT_RUN,
            );
        });
        if env
            .set_int_array_region(&out_start, 0, &[jint::from(start)])
            .is_err()
        {
            return -1;
        }
        let after = if start == platform_wallet_ffi::TXO_RECONCILE_START_CLASSIFY {
            let len = store_after_len.min(store_after.len());
            match env.byte_array_from_slice(&store_after[..len]) {
                Ok(bytes) => JObject::from(bytes),
                Err(_) => return -1,
            }
        } else {
            JObject::null()
        };
        if env
            .set_object_array_element(&out_store_after, 0, after)
            .is_err()
        {
            return -1;
        }
        claim.hand_over();
        jint::from(gate)
    })
}

/// Whether a Kotlin out-array of `length` (as `get_array_length` returned
/// it) has the one slot an export writes.
fn has_out_slot(length: jni::errors::Result<jni::sys::jsize>) -> bool {
    matches!(length, Ok(n) if n >= 1)
}

/// Something a JNI export obtained natively and has not handed to Kotlin
/// yet. Dropped before [`Self::hand_over`] — an early return, or a panic
/// unwinding into `guard` — it runs `release` once.
struct UntilHandedOver<F: FnOnce()> {
    release: Option<F>,
}

impl<F: FnOnce()> UntilHandedOver<F> {
    fn new(release: F) -> Self {
        Self {
            release: Some(release),
        }
    }

    /// Kotlin owns it now.
    fn hand_over(mut self) {
        self.release = None;
    }
}

impl<F: FnOnce()> Drop for UntilHandedOver<F> {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

/// Release the claim a 0 from `walletManagerTxoReconcileBegin` granted,
/// and, as a backstop, any engine guard the run still holds; `ran` is
/// whether the run went ahead, which restarts the wallet's cadence, and is
/// passed on as `TXO_RECONCILE_FINISH_RAN` or `TXO_RECONCILE_FINISH_NOT_RUN`
/// (Kotlin never defers a run). Bridges
/// `platform_wallet_manager_txo_reconcile_finish`. Resolves the manager
/// handle, so Kotlin frees the last page's guard first
/// (`txoReconcileHeldVerdictsFree`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletManagerTxoReconcileFinish(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    ran: jboolean,
) {
    guard(&mut env, (), |env| {
        let Some(wid) = read_id32(env, &wallet_id) else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_txo_reconcile_finish(
                manager_handle as Handle,
                wid.as_ptr(),
                if ran != JNI_FALSE {
                    platform_wallet_ffi::TXO_RECONCILE_FINISH_RAN
                } else {
                    platform_wallet_ffi::TXO_RECONCILE_FINISH_NOT_RUN
                },
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Release the engine guard `walletManagerTxoHealPageJson` or
/// `walletManagerTxoReconcileClassifyOutpoints` handed out as `outHeld[0]`,
/// once its page is applied. Takes no manager handle and touches no handle
/// registry, so it completes whatever is queued there. 0 is a no-op; each
/// value is released once. Bridges
/// `platform_wallet_txo_reconcile_held_verdicts_free`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_txoReconcileHeldVerdictsFree(
    mut env: JNIEnv,
    _class: JClass,
    held: jlong,
) {
    guard(&mut env, (), |_env| unsafe {
        platform_wallet_ffi::platform_wallet_txo_reconcile_held_verdicts_free(
            held as *mut platform_wallet_ffi::TxoReconcileHeldVerdictsFFI,
        )
    })
}

/// Whether a TXO-store reconcile run classifies a page again after it came
/// back stale for the `staleInARow`-th time in a row (counting this one).
/// Bridges `platform_wallet_txo_reconcile_retry_stale_page`, which holds the
/// limit. A negative count is no count at all and reads as 0.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_txoReconcileRetryStalePage(
    mut env: JNIEnv,
    _class: JClass,
    stale_in_a_row: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |_env| {
        let count = u32::try_from(stale_in_a_row).unwrap_or(0);
        if platform_wallet_ffi::platform_wallet_txo_reconcile_retry_stale_page(count) {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// The rows of one heal page, or `None` when the engine handed back a null
/// pointer with a non-zero count, or a row whose script is one: those rows
/// must not be dropped or emptied while `hasMore` / `budgetSpent` are
/// still trusted, or the page would be reported applied without them.
///
/// # Safety
///
/// A non-null `entries` must be valid for `count` rows, each satisfying
/// the pointer contract [`UtxoPageRow::from_heal_row`] documents.
unsafe fn heal_page_rows(
    entries: *const platform_wallet_ffi::TxoHealRowFFI,
    count: usize,
) -> Option<Vec<UtxoPageRow>> {
    if entries.is_null() && count > 0 {
        return None;
    }
    slice_or_empty(entries, count)
        .iter()
        .map(|r| UtxoPageRow::from_heal_row(r))
        .collect()
}

/// One bounded page of the engine's UTXO inventory across every funds
/// account of one wallet, each row with the engine's heal verdict, for the
/// wallet's claimed reconcile run. Bridges
/// `platform_wallet_txo_reconcile_heal_page`.
///
/// Paged rather than swept whole because inventory size is
/// chain-controlled: anyone who knows a watched address can keep sending
/// dust outputs to it, and a periodic full-inventory read would let them
/// decide how much a phone allocates at every steady-state transition and
/// every cadence pass. Nothing bigger than one page is ever formatted,
/// copied across JNI, or parsed.
///
/// Returns a JSON object `{"utxos":[...],"hasMore":<bool>,"budgetSpent":<bool>}`.
/// The run keeps its own place in the inventory: each page starts after
/// the last one reported with `walletManagerTxoReconcileHealPageApplied`,
/// or where the wallet's last run stopped, so the host passes no cursor;
/// a page read again before it is reported is the same page. Keep going
/// while `hasMore` is true. `budgetSpent` is true, with no rows and
/// nothing held, once the run has read its budget of pages: stop the run;
/// the wallet's next run picks up where it stopped. `limit` caps the rows
/// in one page; non-positive passes 0, which means the engine's own
/// default, and the engine clamps its own maximum — this layer holds no
/// copy of either bound. The verdicts are measured against the run's own
/// tip, which the engine keeps; the caller passes no height.
///
/// The page comes back with the engine's wallet-manager read lock still
/// held, so no fork can drop a coin it offers before the page is written.
/// The guard is `outHeld[0]` (0 when nothing is held), written last, only
/// once the page is ready to return, and released with
/// `txoReconcileHeldVerdictsFree` under the rules
/// `walletManagerTxoReconcileClassifyOutpoints` gives.
///
/// Rows carry the engine's own address, flags and verdict. Nothing is
/// derived here: an address computed in this shim could disagree with the
/// one the engine credited the coin under, and the store keys its address
/// rows by that string.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletManagerTxoHealPageJson(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    limit: jint,
    out_held: jlongArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(out) = clear_out_held(env, out_held) else {
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id) else {
            return ptr::null_mut();
        };
        // 0 means "the engine's default page"; the engine also clamps its
        // own maximum, so a host asking for more simply gets less.
        let page_limit = if limit <= 0 { 0usize } else { limit as usize };

        let mut entries: *const platform_wallet_ffi::TxoHealRowFFI = ptr::null();
        let mut count: usize = 0;
        let mut has_more = false;
        let mut budget_spent = false;
        let mut held: *mut platform_wallet_ffi::TxoReconcileHeldVerdictsFFI = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_txo_reconcile_heal_page(
                manager_handle as Handle,
                wid.as_ptr(),
                page_limit,
                &mut entries,
                &mut count,
                &mut has_more,
                &mut budget_spent,
                &mut held,
            )
        };
        // Every exit before the hand-over frees the guard — see
        // `walletManagerTxoReconcileClassifyOutpoints`.
        let unsent = until_held_handed_over(held);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        // SAFETY: the heal page returned `count` rows at `entries` (or
        // null/0), each satisfying the pointer contract `from_heal_row`
        // documents; they are read before the page is freed.
        let rows = unsafe { heal_page_rows(entries, count) };
        // A null or empty page is a no-op to free.
        unsafe {
            platform_wallet_ffi::platform_wallet_txo_reconcile_heal_page_free(
                entries as *mut platform_wallet_ffi::TxoHealRowFFI,
                count,
            )
        };
        let Some(rows) = rows else {
            throw_sdk_exception(
                env,
                99,
                "txo heal page returned a null pointer with a non-zero count, for the page or a row's script",
            );
            return ptr::null_mut();
        };
        let page = if budget_spent {
            UtxoPage::budget_spent()
        } else {
            UtxoPage::new(rows, has_more)
        };
        let json = match serde_json::to_string(&page) {
            Ok(json) => json,
            Err(e) => {
                throw_sdk_exception(env, 1, &format!("inventory page encode failed: {e}"));
                return ptr::null_mut();
            }
        };
        let Ok(page) = env.new_string(json).map(|s| s.into_raw()) else {
            return ptr::null_mut();
        };
        if !send_held(env, &out, held, unsent) {
            return ptr::null_mut();
        }
        page
    })
}

/// Classify a batch of store rows against the engine's live state for the
/// wallet's claimed reconcile run — the reverse half of the reconcile
/// transport, and the reason the heal page carries no spent-outpoint list.
/// The host pages its OWN mirror rows and asks about them a batch at a
/// time, so neither side builds a set over the whole engine inventory.
/// Bridges `platform_wallet_txo_reconcile_classify_outpoints`.
///
/// `queriesJson` is a JSON array of store rows: the account tuple the
/// store files each coin under, its `txid` (lower hex, wire order) and
/// `vout`, and the `scriptHex` the store recorded for it. The account and
/// script are the store's CLAIM — the engine checks both against its own
/// pools rather than trusting them, which is why a bare outpoint is not
/// enough.
///
/// Returns one verdict byte per query, positionally: see the
/// `OUTPOINT_CLASS_*` constants (0 unknown, 1 unspent, 2 known-uncredited,
/// 3 not-owned). A query whose account tag this build cannot map keeps
/// `unknown` and the rest are still answered.
///
/// The answers come back with the engine's wallet-manager read lock still
/// held, so no fork can drop a spender they name before the page is
/// applied. The guard is `outHeld[0]` (0 when nothing is held), written
/// last, only once the answers are ready to return; release it with
/// `txoReconcileHeldVerdictsFree` once the page is applied and before the
/// next call that takes this manager handle — those resolve the handle in
/// the native registry, which must never be waited for while the guard is
/// held. Call outside the persistence callback exclusion and never from a
/// persistence callback: the engine calls those under its write lock.
///
/// Classify every store page the run reads, an empty one (`[]`) too: each
/// call is one page of the run's budget, and names the page
/// `walletManagerTxoReconcileClassifyPageApplied` reports. Once the run
/// has used its budget, `outBudgetSpent[0]` is true, every answer is
/// unknown and nothing is held.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletManagerTxoReconcileClassifyOutpoints(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    queries_json: JString,
    out_budget_spent: jni::sys::jbooleanArray,
    out_held: jlongArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(out) = clear_out_held(env, out_held) else {
            return ptr::null_mut();
        };
        const BUDGET_OUT: &str = "outBudgetSpent must be a BooleanArray(1)";
        if out_budget_spent.is_null() {
            throw_sdk_exception(env, 1, BUDGET_OUT);
            return ptr::null_mut();
        }
        // SAFETY: a non-null `jbooleanArray` from the Kotlin caller.
        let out_budget_spent = unsafe { jni::objects::JBooleanArray::from_raw(out_budget_spent) };
        if !has_out_slot(env.get_array_length(&out_budget_spent))
            || env
                .set_boolean_array_region(&out_budget_spent, 0, &[JNI_FALSE])
                .is_err()
        {
            throw_sdk_exception(env, 1, BUDGET_OUT);
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id) else {
            return ptr::null_mut();
        };
        let raw = match read_jstring(env, &queries_json) {
            Ok(s) => s,
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("outpoint queries {e}"));
                return ptr::null_mut();
            }
        };
        let parsed: Vec<OutpointQuery> = match serde_json::from_str(&raw) {
            Ok(q) => q,
            Err(e) => {
                throw_sdk_exception(env, 1, &format!("malformed outpoint queries: {e}"));
                return ptr::null_mut();
            }
        };
        // Scripts are owned here for the duration of the call — the query
        // struct borrows them by pointer.
        let mut scripts: Vec<Vec<u8>> = Vec::with_capacity(parsed.len());
        let mut queries: Vec<platform_wallet_ffi::OutpointOwnershipQueryFFI> =
            Vec::with_capacity(parsed.len());
        for q in &parsed {
            match q.to_ffi() {
                Ok((query, script)) => {
                    scripts.push(script);
                    // Its script pointer is filled below, once `scripts`
                    // has stopped reallocating.
                    queries.push(query);
                }
                Err(message) => {
                    throw_sdk_exception(env, 1, message);
                    return ptr::null_mut();
                }
            }
        }
        for (query, script) in queries.iter_mut().zip(scripts.iter()) {
            query.script_pubkey = if script.is_empty() {
                ptr::null()
            } else {
                script.as_ptr()
            };
            query.script_pubkey_len = script.len();
        }

        // Caller-allocated answers, one byte per query.
        let mut classes = vec![platform_wallet_ffi::OUTPOINT_CLASS_UNKNOWN; queries.len()];
        let mut budget_spent = false;
        let mut held: *mut platform_wallet_ffi::TxoReconcileHeldVerdictsFFI = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_txo_reconcile_classify_outpoints(
                manager_handle as Handle,
                wid.as_ptr(),
                queries.as_ptr(),
                queries.len(),
                classes.as_mut_ptr(),
                &mut budget_spent,
                &mut held,
            )
        };
        // From here every exit — an error, a failed write, a panic that
        // `guard` catches — frees the guard, until Kotlin owns it.
        let unsent = until_held_handed_over(held);
        // `scripts` must outlive the call above; this keeps that explicit
        // against a future reorder.
        drop(scripts);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if budget_spent
            && env
                .set_boolean_array_region(&out_budget_spent, 0, &[JNI_TRUE])
                .is_err()
        {
            return ptr::null_mut();
        }
        let Ok(answers) = env.byte_array_from_slice(&classes).map(|a| a.into_raw()) else {
            return ptr::null_mut();
        };
        if !send_held(env, &out, held, unsent) {
            return ptr::null_mut();
        }
        answers
    })
}

/// The host has applied (and released the guard of) the heal page it last
/// read: the run's next heal page starts after it, and so does the
/// wallet's next run if this one stops here. Returns whether the run has
/// budget left for another page. Bridges
/// `platform_wallet_txo_reconcile_heal_page_applied`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletManagerTxoReconcileHealPageApplied(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(wid) = read_id32(env, &wallet_id) else {
            return JNI_FALSE;
        };
        let mut may_continue = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_txo_reconcile_heal_page_applied(
                manager_handle as Handle,
                wid.as_ptr(),
                &mut may_continue,
            )
        };
        page_applied_answer(env, result, may_continue)
    })
}

/// The host has applied (and released the guard of) the store page it last
/// classified. `nextAfter` is the host's own store cursor past that page,
/// at most `TXO_RECONCILE_STORE_CURSOR_MAX` bytes, which
/// `walletManagerTxoReconcileBegin` hands back to the wallet's next run;
/// null when that was the store's last page, which ends the cycle.
/// Returns whether the run has budget left for another page. Bridges
/// `platform_wallet_txo_reconcile_classify_page_applied`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletManagerTxoReconcileClassifyPageApplied(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    next_after: JByteArray,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(wid) = read_id32(env, &wallet_id) else {
            return JNI_FALSE;
        };
        let after = if next_after.is_null() {
            None
        } else {
            match env.convert_byte_array(&next_after) {
                Ok(bytes) => Some(bytes),
                Err(_) => return JNI_FALSE,
            }
        };
        let mut may_continue = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_txo_reconcile_classify_page_applied(
                manager_handle as Handle,
                wid.as_ptr(),
                after.as_ref().map_or(ptr::null(), |bytes| bytes.as_ptr()),
                after.as_ref().map_or(0, Vec::len),
                after.is_none(),
                &mut may_continue,
            )
        };
        page_applied_answer(env, result, may_continue)
    })
}

/// The answer a `…PageApplied` export returns: whether the run has budget
/// left for another page, false (with the SDK exception pending) when the
/// report failed.
fn page_applied_answer(
    env: &mut JNIEnv,
    result: PlatformWalletFFIResult,
    may_continue: bool,
) -> jboolean {
    if take_pwffi_error(env, result) || !may_continue {
        return JNI_FALSE;
    }
    JNI_TRUE
}

/// Validate `outHeld` as a `LongArray(1)` and write "nothing held" to it,
/// before any other check of a held read can return, so a reused array
/// never carries a token from an earlier call into this one, whichever way
/// this call ends. Throws and returns `None` on a null or short array.
fn clear_out_held<'local>(
    env: &mut JNIEnv<'local>,
    out_held: jlongArray,
) -> Option<jni::objects::JLongArray<'local>> {
    const HELD_OUT: &str = "outHeld must be a LongArray(1)";
    if out_held.is_null() {
        throw_sdk_exception(env, 1, HELD_OUT);
        return None;
    }
    // SAFETY: a non-null `jlongArray` from the Kotlin caller.
    let out = unsafe { jni::objects::JLongArray::from_raw(out_held) };
    if !has_out_slot(env.get_array_length(&out))
        || env.set_long_array_region(&out, 0, &[0]).is_err()
    {
        throw_sdk_exception(env, 1, HELD_OUT);
        return None;
    }
    Some(out)
}

/// The guard for a held-verdicts token `walletManagerTxoHealPageJson` or
/// `walletManagerTxoReconcileClassifyOutpoints` has not handed to Kotlin
/// yet: dropped before the hand-over — an early return, or a panic
/// unwinding into `guard` — it frees the token at once (null frees
/// nothing). Left to `walletManagerTxoReconcileFinish` instead, it would be
/// released only by a call that resolves the manager handle in the native
/// registry while the guard is still held, the registry/engine lock cycle
/// the token exists to avoid.
fn until_held_handed_over(
    held: *mut platform_wallet_ffi::TxoReconcileHeldVerdictsFFI,
) -> UntilHandedOver<impl FnOnce()> {
    // SAFETY: `held` came from the native held read and is freed here only
    // if it was never handed over, so nothing else frees it.
    UntilHandedOver::new(move || unsafe {
        platform_wallet_ffi::platform_wallet_txo_reconcile_held_verdicts_free(held)
    })
}

/// Write `held` to `outHeld[0]`, last, once the call's answer is ready to
/// return, and hand it to Kotlin, which frees it with
/// `txoReconcileHeldVerdictsFree`. `false` — the token freed here, by
/// `unsent` — when the write failed.
fn send_held(
    env: &mut JNIEnv,
    out: &jni::objects::JLongArray,
    held: *mut platform_wallet_ffi::TxoReconcileHeldVerdictsFFI,
    unsent: UntilHandedOver<impl FnOnce()>,
) -> bool {
    if env.set_long_array_region(out, 0, &[held as jlong]).is_err() {
        return false;
    }
    unsent.hand_over();
    true
}

/// Read a 32-byte id from a Java `byte[]`; throws + returns None on the
/// wrong length or a JNI error.
fn read_id32(env: &mut JNIEnv, arr: &JByteArray) -> Option<[u8; 32]> {
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "wallet_id byte[] was null/invalid");
            return None;
        }
    };
    if bytes.len() != 32 {
        throw_sdk_exception(
            env,
            1,
            &format!("wallet_id must be 32 bytes, got {}", bytes.len()),
        );
        return None;
    }
    let mut id = [0u8; 32];
    id.copy_from_slice(&bytes);
    Some(id)
}

/// Read a required 20-byte `byte[]` (e.g. a voting-key hash160) into `[u8; 20]`;
/// throws + returns None on a null/invalid array or a wrong length.
fn read_id20(env: &mut JNIEnv, arr: &JByteArray) -> Option<[u8; 20]> {
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "votingKeyId byte[] was null/invalid");
            return None;
        }
    };
    if bytes.len() != 20 {
        throw_sdk_exception(
            env,
            1,
            &format!("votingKeyId must be 20 bytes, got {}", bytes.len()),
        );
        return None;
    }
    let mut id = [0u8; 20];
    id.copy_from_slice(&bytes);
    Some(id)
}

/// Read a required Java `String` into an owned `CString`; throws + returns
/// None on JVM null, a JNI error, an empty string, or an interior NUL.
fn read_cstring_required(env: &mut JNIEnv, s: &JString, field: &str) -> Option<std::ffi::CString> {
    if s.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} was null"));
        return None;
    }
    let owned = match read_jcstring(env, s) {
        Ok(c) => c,
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} contained an interior NUL"));
            return None;
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            return None;
        }
    };
    if owned.is_empty() {
        throw_sdk_exception(env, 1, &format!("{field} was empty"));
        return None;
    }
    Some(owned)
}

/// Read an optional Java `String` into `Option<CString>`; JVM null →
/// `Ok(None)`. Returns `Err(())` (after throwing) on an unreadable or
/// malformed string or an interior NUL.
fn read_cstring_opt(
    env: &mut JNIEnv,
    s: &JString,
    field: &str,
) -> Result<Option<std::ffi::CString>, ()> {
    if s.is_null() {
        return Ok(None);
    }
    match read_jcstring(env, s) {
        Ok(c) => Ok(Some(c)),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} contained an interior NUL"));
            Err(())
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            Err(())
        }
    }
}

/// Read a Java `String[]` into owned `CString`s plus a parallel `*const
/// c_char` pointer vec. The returned `Vec<CString>` OWNS the memory the
/// pointer vec references — both must outlive the FFI call. A null element,
/// or one that cannot become a C string (an interior NUL), is passed as an
/// empty string: the count the caller gave is kept, so the FFI can tell a
/// list of unusable entries from an empty one.
fn read_cstring_array(
    env: &mut JNIEnv,
    arr: &JObjectArray,
) -> Result<(Vec<std::ffi::CString>, Vec<*const std::os::raw::c_char>), jni::errors::Error> {
    if arr.is_null() {
        return Ok((Vec::new(), Vec::new()));
    }
    let len = env.get_array_length(arr)? as usize;
    let mut owned: Vec<std::ffi::CString> = Vec::with_capacity(len);
    for i in 0..len {
        // One local frame per element: the element and the references the
        // string read takes would otherwise stay in the native frame until
        // the call returns.
        let entry = env.with_local_frame(4, |env| -> Result<_, jni::errors::Error> {
            let element = env.get_object_array_element(arr, i as i32)?;
            if element.is_null() {
                return Ok(std::ffi::CString::default());
            }
            // A string the JVM cannot hand over (out of memory) or that is not
            // well-formed UTF-16 fails the whole call: the caller must not
            // start with part of the list or with a rewritten entry.
            let jstr = JString::from(element);
            match read_jcstring(env, &jstr) {
                Ok(c) => Ok(c),
                Err(JCStringError::InteriorNul) => Ok(std::ffi::CString::default()),
                Err(e) => Err(e.into()),
            }
        })?;
        owned.push(entry);
    }
    let ptrs: Vec<*const std::os::raw::c_char> = owned.iter().map(|c| c.as_ptr()).collect();
    Ok((owned, ptrs))
}

// ── Wallet-memory snapshots (Wave-1B) ─────────────────────────────────
//
// Read-only in-memory-state accessors backing the Kotlin
// `WalletMemoryExplorerView` port (additive methods on
// `ManagedPlatformWallet`). Wallet-handle-scoped, mirroring the existing
// per-wallet accessors above.

/// Owns the list allocation returned by
/// `platform_wallet_tracked_asset_locks_list`. Keeping this guard alive while
/// JVM objects are built makes every early-return/allocation-failure path call
/// the paired native free function.
struct TrackedAssetLockListGuard {
    entries: *const platform_wallet_ffi::core_wallet_types::TrackedAssetLockEntryFFI,
    count: usize,
}

impl Drop for TrackedAssetLockListGuard {
    fn drop(&mut self) {
        unsafe {
            platform_wallet_ffi::platform_wallet_tracked_asset_locks_free(
                self.entries as *mut _,
                self.count,
            )
        }
    }
}

/// Copy an `IdentifierArray` into a flat JVM `byte[]` (concatenated 32-byte
/// ids) and free the Rust buffer. The Kotlin side splits into 32-byte rows.
fn identifier_array_to_flat(env: &mut JNIEnv, mut arr: IdentifierArray) -> jbyteArray {
    let mut flat = Vec::with_capacity(arr.count * 32);
    if !arr.items.is_null() && arr.count > 0 {
        let rows = unsafe { std::slice::from_raw_parts(arr.items, arr.count) };
        for id in rows {
            flat.extend_from_slice(id);
        }
    }
    unsafe {
        platform_wallet_ffi::platform_wallet_identifier_array_free(&mut arr as *mut IdentifierArray)
    };
    env.byte_array_from_slice(&flat)
        .map(|a| a.into_raw())
        .unwrap_or(ptr::null_mut())
}

/// In-memory summary of a wallet's Rust-side state as a `long[4]` =
/// `[identitiesCount, watchedCount, lastScannedIndex, trackedAssetLocksCount]`.
/// Bridges `platform_wallet_get_in_memory_summary` (Swift
/// `wallet.inMemorySummary()` behind `WalletMemoryExplorerView`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletInMemorySummary(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut summary = platform_wallet_ffi::PlatformWalletMemorySummaryFFI {
            identities_count: 0,
            watched_count: 0,
            last_scanned_index: 0,
            tracked_asset_locks_count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_in_memory_summary(
                wallet_handle as Handle,
                &mut summary as *mut platform_wallet_ffi::PlatformWalletMemorySummaryFFI,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let quad = [
            summary.identities_count as jlong,
            summary.watched_count as jlong,
            summary.last_scanned_index as jlong,
            summary.tracked_asset_locks_count as jlong,
        ];
        let Ok(arr) = env.new_long_array(4) else {
            return ptr::null_mut();
        };
        if env.set_long_array_region(&arr, 0, &quad).is_err() {
            return ptr::null_mut();
        }
        arr.into_raw()
    })
}

/// Constructor of `TrackedAssetLockNativeData`: outpoint txid and vout, lock
/// type, status, registration index, instant-lock flag, chain-lock height, the
/// recorded identity recipient (`null` when the row has none), whether the
/// lock is an unassigned unbound top-up, and whether it records
/// Platform-address recipients.
const TRACKED_ASSET_LOCK_ROW_CONSTRUCTOR: &str = "([BIIBIZI[BZZ)V";

/// Copy the manager-owned tracked-asset-lock snapshot into Kotlin value
/// objects. No Rust pointer escapes this call; the paired list allocation is
/// freed by [`TrackedAssetLockListGuard`] on success and every failure path.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_trackedAssetLocks(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id) else {
            return ptr::null_mut();
        };
        let mut entries = ptr::null();
        let mut count = 0usize;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_tracked_asset_locks_list(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                &mut entries,
                &mut count,
            )
        };
        let _list_guard = TrackedAssetLockListGuard { entries, count };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if count > 0 && entries.is_null() {
            throw_sdk_exception(
                env,
                99,
                "tracked asset-lock native list returned a null pointer with a non-zero count",
            );
            return ptr::null_mut();
        }
        if count > i32::MAX as usize {
            throw_sdk_exception(env, 99, "tracked asset-lock snapshot is too large");
            return ptr::null_mut();
        }

        let row_class =
            match env.find_class("org/dashfoundation/dashsdk/ffi/TrackedAssetLockNativeData") {
                Ok(class) => class,
                Err(_) => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 99, "tracked asset-lock row class was not found");
                    return ptr::null_mut();
                }
            };
        let rows = match env.new_object_array(count as i32, &row_class, JObject::null()) {
            Ok(rows) => rows,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "tracked asset-lock array allocation failed");
                return ptr::null_mut();
            }
        };

        let native_rows = if count == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(entries, count) }
        };
        for (index, row) in native_rows.iter().enumerate() {
            let built = env.with_local_frame(8, |env| -> Result<(), jni::errors::Error> {
                let txid = env.byte_array_from_slice(&row.outpoint_txid)?;
                // The recorded recipient crosses only when the row has one;
                // its zero-filled bytes otherwise mean nothing.
                let identity_recipient: JObject = if row.has_identity_recipient {
                    env.byte_array_from_slice(&row.identity_recipient)?.into()
                } else {
                    JObject::null()
                };
                let object = env.new_object(
                    &row_class,
                    TRACKED_ASSET_LOCK_ROW_CONSTRUCTOR,
                    &[
                        JValue::Object(txid.as_ref()),
                        JValue::Int(row.outpoint_vout as jint),
                        JValue::Int(row.lock_type as jint),
                        JValue::Byte(row.status as i8),
                        JValue::Int(row.registration_index as jint),
                        JValue::Bool(row.instant_lock_present as u8),
                        JValue::Int(row.chain_lock_height as jint),
                        JValue::Object(&identity_recipient),
                        JValue::Bool(row.identity_recipient_unassigned as u8),
                        JValue::Bool(row.has_platform_address_recipients as u8),
                    ],
                )?;
                env.set_object_array_element(&rows, index as i32, object)
            });
            if built.is_err() {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "tracked asset-lock row allocation failed");
                return ptr::null_mut();
            }
        }

        match env.new_object(
            "org/dashfoundation/dashsdk/ffi/TrackedAssetLocksNativeResult",
            "([Lorg/dashfoundation/dashsdk/ffi/TrackedAssetLockNativeData;)V",
            &[JValue::Object(rows.as_ref())],
        ) {
            Ok(result) => result.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "tracked asset-lock result allocation failed");
                ptr::null_mut()
            }
        }
    })
}

/// The ids of every identity the wallet currently manages, as a flat
/// `byte[]` (concatenated 32-byte ids). Bridges
/// `platform_wallet_list_in_memory_identity_ids` (Swift
/// `wallet.inMemoryIdentityIds()`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletInMemoryIdentityIds(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut out = IdentifierArray {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_list_in_memory_identity_ids(
                wallet_handle as Handle,
                &mut out as *mut IdentifierArray,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        identifier_array_to_flat(env, out)
    })
}

/// The ids of every out-of-wallet / observed identity, as a flat `byte[]`.
/// Bridges `platform_wallet_list_in_memory_watched_identity_ids` (Swift
/// `wallet.inMemoryWatchedIdentityIds()`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletInMemoryWatchedIdentityIds(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut out = IdentifierArray {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_list_in_memory_watched_identity_ids(
                wallet_handle as Handle,
                &mut out as *mut IdentifierArray,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        identifier_array_to_flat(env, out)
    })
}

/// The proTxHashes of every masternode whose voting key hash matches the
/// 20-byte `votingKeyId`, as a flat `byte[]` (concatenated 32-byte
/// proTxHashes; Kotlin splits into 32-byte rows). Replaces dashj's
/// `MasternodeListManager.getMasternodesByVotingKey(votingKeyId)` used by
/// contested-username voting. An empty array means no matching entry in
/// the accepted local list. Throws if the list is unavailable or fails
/// SPV's freshness checks. Bridges
/// `platform_wallet_manager_masternodes_by_voting_key`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_masternodesByVotingKey(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    voting_key_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(key) = read_id20(env, &voting_key_id) else {
            return ptr::null_mut();
        };
        let mut out = IdentifierArray {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_masternodes_by_voting_key(
                manager_handle as Handle,
                key.as_ptr(),
                &mut out as *mut IdentifierArray,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        identifier_array_to_flat(env, out)
    })
}

/// The BIP-9 identity index recorded on a managed-identity snapshot handle,
/// or `-1` when the identity is out-of-wallet (no index). Bridges
/// `managed_identity_get_identity_index` (Swift `mi.getIdentityIndex()`).
/// `identityHandle` comes from `TokensNative.getManagedIdentity`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_managedIdentityGetIdentityIndex(
    mut env: JNIEnv,
    _class: JClass,
    identity_handle: jlong,
) -> jlong {
    guard(&mut env, -1, |env| {
        let mut has_index = false;
        let mut index: u32 = 0;
        let result = unsafe {
            platform_wallet_ffi::managed_identity_get_identity_index(
                identity_handle as Handle,
                &mut has_index as *mut bool,
                &mut index as *mut u32,
            )
        };
        if take_pwffi_error(env, result) {
            return -1;
        }
        if has_index {
            index as jlong
        } else {
            -1
        }
    })
}

/// The lifecycle status of a managed-identity snapshot handle as its
/// `IdentityStatusFFI` discriminant (0 Unknown, 1 PendingCreation, 2 Active,
/// 3 FailedCreation, 4 NotFound). Bridges `managed_identity_get_status`
/// (Swift `mi.getStatus()`). Returns `-1` after throwing on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_managedIdentityGetStatus(
    mut env: JNIEnv,
    _class: JClass,
    identity_handle: jlong,
) -> jint {
    guard(&mut env, -1, |env| {
        let mut status: u8 = 0;
        let result = unsafe {
            platform_wallet_ffi::managed_identity_get_status(
                identity_handle as Handle,
                &mut status as *mut u8,
            )
        };
        if take_pwffi_error(env, result) {
            return -1;
        }
        status as jint
    })
}

// ── DAPI address ban list (manager-scoped, Wave-1B) ───────────────────

/// Snapshot of every DAPI address' ban state as a JSON array string, or
/// null when the list is empty / after throwing. Bridges
/// `platform_wallet_manager_address_ban_info` (Swift `BannedAddressesView`).
/// Manager-scoped (takes the manager handle).
///
/// Each element:
/// `{"address": "<uri>", "banned": <bool>, "banCount": <u32>,
/// "bannedUntilMs": <i64>, "reason": "<string|null>"}`.
///
/// The Rust rows (incl. heap-owned `address` / `reason` C strings) are
/// freed via `platform_wallet_manager_address_ban_info_free` before this
/// returns.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_managerAddressBanInfo(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut entries: *const platform_wallet_ffi::AddressBanInfoFFI = ptr::null();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_address_ban_info(
                manager_handle as Handle,
                &mut entries as *mut *const platform_wallet_ffi::AddressBanInfoFFI,
                &mut count as *mut usize,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        // Build a JSON array from the rows before freeing them.
        let json = if entries.is_null() || count == 0 {
            String::from("[]")
        } else {
            let rows = unsafe { std::slice::from_raw_parts(entries, count) };
            let mut items: Vec<String> = Vec::with_capacity(count);
            for row in rows {
                let address = cstr_opt(row.address);
                let reason = cstr_opt(row.reason);
                items.push(format!(
                    "{{\"address\":{},\"banned\":{},\"banCount\":{},\"bannedUntilMs\":{},\"reason\":{}}}",
                    json_string_or_null(address.as_deref()),
                    row.banned,
                    row.ban_count,
                    row.banned_until_ms,
                    json_string_or_null(reason.as_deref()),
                ));
            }
            format!("[{}]", items.join(","))
        };

        // Free the Rust-owned rows (walks each row's C strings first).
        if !entries.is_null() && count > 0 {
            unsafe {
                platform_wallet_ffi::platform_wallet_manager_address_ban_info_free(
                    entries as *mut platform_wallet_ffi::AddressBanInfoFFI,
                    count,
                )
            };
        }

        env.new_string(json)
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Read a nullable Rust C string into an owned `String`, or `None` when the
/// pointer is null. Does NOT free — the paired `*_free` reclaims the buffer.
fn cstr_opt(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        None
    } else {
        Some(
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// Encode an optional string as a JSON string literal (with the minimal
/// escaping the ban fields need — quote and backslash), or the bare `null`
/// token when absent.
fn json_string_or_null(s: Option<&str>) -> String {
    match s {
        None => String::from("null"),
        Some(value) => {
            let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{escaped}\"")
        }
    }
}

// ── Withdrawal preflight reason (micro-gap, Wave-1B) ──────────────────

/// Preflight an AUTO withdrawal and return the advisory reason string when
/// the account can't fund one — the `success_with_message` reason the
/// existing [`Java_..._walletPlatformAddressPreflightWithdrawal`] discards.
/// Returns the reason string when `can_withdraw == false` and a message was
/// recorded; null when the withdrawal CAN proceed (no reason to show) or no
/// message was set. Throws only on a structural FFI error.
///
/// This is the second half of the micro-gap split: the existing
/// triple-returning entry point stays the authoritative `canWithdraw` gate
/// (source-compatible — its ABI is unchanged), and this sibling surfaces the
/// human-readable "why not" without touching it.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_walletPlatformAddressPreflightWithdrawalReason(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    core_fee_per_byte: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject sign errors at the boundary — negatives would otherwise
        // bit-cast to huge u32s on the FFI call.
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }
        if core_fee_per_byte < 0 {
            throw_sdk_exception(env, 1, "coreFeePerByte must be non-negative");
            return ptr::null_mut();
        }

        let mut addr_handle: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_platform(
                wallet_handle as Handle,
                &mut addr_handle as *mut Handle,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let mut preflight = platform_wallet_ffi::WithdrawalPreflightFFI {
            can_withdraw: false,
            net_withdrawable: 0,
            estimated_fee: 0,
        };
        let mut preflight_result = unsafe {
            platform_wallet_ffi::platform_address_wallet_preflight_withdrawal(
                addr_handle,
                account_index as u32,
                core_fee_per_byte as u32,
                &mut preflight as *mut platform_wallet_ffi::WithdrawalPreflightFFI,
            )
        };

        // A structural failure is a non-Success code -> throw via the shared
        // mapping (which also frees the message). A Success code with a
        // non-null message on the `can_withdraw == false` path is the
        // advisory reason we want to surface.
        let out = if preflight_result.code != PlatformWalletFFIResultCode::Success {
            throw_pwffi(env, &mut preflight_result);
            ptr::null_mut()
        } else {
            let reason = cstr_opt(preflight_result.message);
            // The message is only meaningful when the withdrawal is blocked;
            // a fundable preflight has no "reason".
            let out = if !preflight.can_withdraw {
                match reason {
                    Some(msg) if !msg.is_empty() => env
                        .new_string(msg)
                        .map(|s| s.into_raw())
                        .unwrap_or(ptr::null_mut()),
                    _ => ptr::null_mut(),
                }
            } else {
                ptr::null_mut()
            };
            // Free the Success message buffer regardless (take_pwffi_error
            // only frees on the error path).
            unsafe { platform_wallet_ffi_result_free(&mut preflight_result) };
            out
        };

        let destroy_result =
            unsafe { platform_wallet_ffi::platform_address_wallet_destroy(addr_handle) };
        if !env.exception_check().unwrap_or(false) {
            let _ = take_pwffi_error(env, destroy_result);
        } else {
            unsafe { platform_wallet_ffi_result_free(&mut { destroy_result }) };
        }

        out
    })
}

/// Throw a `DashSDKException` for a non-Success `PlatformWalletFFIResult`
/// and free its message. Mirrors the throw half of
/// [`crate::support::take_pwffi_error`] for callers that need to inspect a
/// Success-coded message first (so they can't hand the result to
/// `take_pwffi_error`, which treats Success as "no error, nothing to free").
fn throw_pwffi(env: &mut JNIEnv, result: &mut PlatformWalletFFIResult) {
    throw_pwffi_result(env, result);
    unsafe { platform_wallet_ffi_result_free(result) };
}

/// Ordered wallet bring-up: identity → contacts → contact-account drain, run
/// as one bounded call so the host can start Core SPV knowing the DIP-15
/// contact addresses exist and will be in the first filter set — the JNI
/// bridge over `platform_wallet_manager_start_wallet_subsystems`. The
/// ordering, retry policy and budget all live Rust-side
/// (`platform_wallet::manager::startup`); iOS binds the same call as
/// `PlatformWalletManagerStartup.swift`.
///
/// `mnemonicResolverHandle` is nullable (0): required for a Keychain-backed
/// external-signable wallet; 0 means the wallet holds resident keys. Without
/// it the drain is skipped and the pending count reported.
/// `identitySignerHandle` is nullable (0): 0 skips the DIP-15 auto-accept
/// pass. `budgetSecs` 0 selects the crate default (20s) — the call always
/// terminates, because it gates Core SPV. `gapLimit` 0 selects the default.
///
/// Returns the outcome as a fixed 57-byte big-endian blob (decoded by
/// `WalletStartupOutcome.decode` in Kotlin — the layouts must match):
///
/// | offset | size | field |
/// |---|---|---|
/// | 0  | 1  | status (`WalletStartupStatusFFI` discriminant) |
/// | 1  | 1  | hasIdentityId (0/1) |
/// | 2  | 32 | identityId (valid only when hasIdentityId=1) |
/// | 34 | 4  | discoveryAttempts (u32) |
/// | 38 | 1  | dashpaySyncRan (0/1) |
/// | 39 | 1  | seedBindingUnverified (0/1) |
/// | 40 | 1  | identityScanIncomplete (0/1) |
/// | 41 | 4  | contactAccountsDrained (u32) |
/// | 45 | 4  | contactAccountsPending (u32) |
/// | 49 | 8  | elapsedMs (u64) |
///
/// Throws only for a malformed request (bad handle, unknown wallet, bad
/// argument) — an unreachable Platform, a failed sync pass or an unfinished
/// drain all come back through the blob's status, because the host must be
/// able to start Core SPV regardless.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletManagerNative_startWalletSubsystems(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    mnemonic_resolver_handle: jlong,
    identity_signer_handle: jlong,
    budget_secs: jlong,
    gap_limit: jint,
) -> jbyteArray {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id) else {
            return std::ptr::null_mut();
        };
        if budget_secs < 0 {
            throw_sdk_exception(env, 1, "budgetSecs must be non-negative");
            return std::ptr::null_mut();
        }
        if gap_limit < 0 {
            throw_sdk_exception(env, 1, "gapLimit must be non-negative");
            return std::ptr::null_mut();
        }

        let mut outcome = platform_wallet_ffi::wallet_startup::WalletStartupOutcomeFFI {
            status: 0,
            has_identity_id: false,
            identity_id: [0u8; 32],
            discovery_attempts: 0,
            dashpay_sync_ran: false,
            seed_binding_unverified: false,
            identity_scan_incomplete: false,
            contact_accounts_drained: 0,
            contact_accounts_pending: 0,
            elapsed_ms: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::wallet_startup::platform_wallet_manager_start_wallet_subsystems(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                mnemonic_resolver_handle as *mut rs_sdk_ffi::MnemonicResolverHandle,
                identity_signer_handle as *mut rs_sdk_ffi::SignerHandle,
                budget_secs as u64,
                gap_limit as u32,
                &mut outcome,
            )
        };
        if take_pwffi_error(env, result) {
            return std::ptr::null_mut();
        }

        let mut blob = [0u8; 57];
        blob[0] = outcome.status;
        blob[1] = outcome.has_identity_id as u8;
        blob[2..34].copy_from_slice(&outcome.identity_id);
        blob[34..38].copy_from_slice(&outcome.discovery_attempts.to_be_bytes());
        blob[38] = outcome.dashpay_sync_ran as u8;
        blob[39] = outcome.seed_binding_unverified as u8;
        blob[40] = outcome.identity_scan_incomplete as u8;
        blob[41..45].copy_from_slice(&outcome.contact_accounts_drained.to_be_bytes());
        blob[45..49].copy_from_slice(&outcome.contact_accounts_pending.to_be_bytes());
        blob[49..57].copy_from_slice(&outcome.elapsed_ms.to_be_bytes());
        match env.byte_array_from_slice(&blob) {
            Ok(array) => array.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "startup outcome blob allocation failed");
                std::ptr::null_mut()
            }
        }
    })
}

#[cfg(test)]
mod tests {
    //! The TXO-reconcile transport codecs against the golden payloads the
    //! Kotlin `PlatformWalletPersistenceHandlerTest` reads too, so the
    //! serde models here and the kotlinx models there cannot drift apart
    //! silently.

    use super::*;
    use crate::decision_proposals::tests::kotlin_signature_in;
    use dpp::address_funds::PlatformAddress;
    use platform_wallet_ffi::{
        AccountTypeTagFFI, StandardAccountTypeTagFFI, TxoHealRowFFI, WalletUtxoEntryFFI,
        TXO_HEAL_VERDICT_ELIGIBLE, TXO_HEAL_VERDICT_IMMATURE, TXO_HEAL_VERDICT_INVALID,
    };
    use std::ffi::CString;

    /// The checked-in transport payloads, shared byte-for-byte with the
    /// Kotlin tests (`theInventoryDecoderReadsTheGoldenRustPage`,
    /// `classificationQueriesMatchTheGoldenRustInput`). Referenced from the
    /// single canonical copy in the Kotlin SDK's test resources.
    const GOLDEN: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/txo_reconcile_transport_v1.json"
    ));

    fn golden() -> serde_json::Value {
        serde_json::from_str(GOLDEN).expect("golden fixture must parse")
    }

    /// A txid whose bytes count up from `first`, so a byte-order slip shows.
    fn txid(first: u8) -> [u8; 32] {
        std::array::from_fn(|i| first + i as u8)
    }

    fn p2pkh(fill: u8) -> Vec<u8> {
        let mut script = vec![0x76, 0xa9, 0x14];
        script.extend([fill; 20]);
        script.extend([0x88, 0xac]);
        script
    }

    /// One heal-page row plus the buffers it points into, kept alive with it.
    struct Coin {
        row: TxoHealRowFFI,
        _address: CString,
        script: Vec<u8>,
    }

    impl Coin {
        fn entry(&self) -> &WalletUtxoEntryFFI {
            &self.row.utxo
        }
    }

    struct CoinSpec {
        type_tag: AccountTypeTagFFI,
        standard_tag: StandardAccountTypeTagFFI,
        index: u32,
        registration_index: u32,
        key_class: u32,
        identities: [[u8; 32]; 2],
        txid: [u8; 32],
        vout: u32,
        value: u64,
        address: &'static str,
        script: Vec<u8>,
        height: u32,
        /// confirmed, instantlocked, coinbase, locked.
        flags: [bool; 4],
        heal_verdict: u8,
    }

    impl CoinSpec {
        fn build(self) -> Coin {
            let address = CString::new(self.address).expect("fixture address has no NUL");
            let script = self.script;
            let entry = WalletUtxoEntryFFI {
                type_tag: self.type_tag,
                standard_tag: self.standard_tag,
                index: self.index,
                registration_index: self.registration_index,
                key_class: self.key_class,
                user_identity_id: self.identities[0],
                friend_identity_id: self.identities[1],
                outpoint: platform_wallet_ffi::OutPointFFI {
                    txid: self.txid,
                    vout: self.vout,
                },
                value_duffs: self.value,
                address: address.as_ptr() as *mut c_char,
                // Null when empty, as the accessor hands it over.
                script_pubkey: if script.is_empty() {
                    ptr::null_mut()
                } else {
                    script.as_ptr() as *mut u8
                },
                script_pubkey_len: script.len(),
                height: self.height,
                is_confirmed: self.flags[0],
                is_instantlocked: self.flags[1],
                is_coinbase: self.flags[2],
                is_locked: self.flags[3],
            };
            Coin {
                row: TxoHealRowFFI {
                    utxo: entry,
                    verdict: self.heal_verdict,
                },
                _address: address,
                script,
            }
        }
    }

    const NO_IDENTITY: [[u8; 32]; 2] = [[0u8; 32]; 2];
    const DASHPAY_IDENTITIES: [[u8; 32]; 2] = [[0xa1; 32], [0xb2; 32]];

    /// The four golden coins: a zero-valued BIP44 account, non-default
    /// account fields with every flag set, a registration index with no
    /// address form, and a DashPay account with both identity halves.
    fn golden_coins() -> Vec<Coin> {
        vec![
            CoinSpec {
                type_tag: AccountTypeTagFFI::Standard,
                standard_tag: StandardAccountTypeTagFFI::Bip44,
                index: 0,
                registration_index: 0,
                key_class: 0,
                identities: NO_IDENTITY,
                txid: txid(0x00),
                vout: 0,
                value: 19_549,
                address: "yStxXHHzhAx58JhaPBNhn3xsH93UwBM2nd",
                script: p2pkh(0x5b),
                height: 1_534_921,
                flags: [true, false, false, false],
                heal_verdict: TXO_HEAL_VERDICT_ELIGIBLE,
            }
            .build(),
            CoinSpec {
                type_tag: AccountTypeTagFFI::Standard,
                standard_tag: StandardAccountTypeTagFFI::Bip32,
                index: 2,
                registration_index: 0,
                key_class: 0,
                identities: NO_IDENTITY,
                txid: txid(0x20),
                vout: 7,
                value: 5_000_000_000,
                address: "yGoldenFixtureBip32Addr",
                script: p2pkh(0xc3),
                height: 1_400_000,
                flags: [true, true, true, true],
                heal_verdict: TXO_HEAL_VERDICT_ELIGIBLE,
            }
            .build(),
            CoinSpec {
                type_tag: AccountTypeTagFFI::IdentityTopUp,
                standard_tag: StandardAccountTypeTagFFI::Bip44,
                index: 0,
                registration_index: 4,
                key_class: 0,
                identities: NO_IDENTITY,
                txid: txid(0x40),
                vout: 1,
                value: 100_000,
                address: "",
                script: Vec::new(),
                height: 0,
                flags: [false, false, false, false],
                heal_verdict: TXO_HEAL_VERDICT_INVALID,
            }
            .build(),
            CoinSpec {
                type_tag: AccountTypeTagFFI::DashpayReceivingFunds,
                standard_tag: StandardAccountTypeTagFFI::Bip44,
                index: 1,
                registration_index: 0,
                key_class: 0,
                identities: DASHPAY_IDENTITIES,
                txid: txid(0x60),
                vout: 3,
                value: 250_000,
                address: "yGoldenFixtureDashPayAddr",
                script: p2pkh(0xd4),
                height: 1_534_000,
                flags: [true, true, false, false],
                heal_verdict: TXO_HEAL_VERDICT_IMMATURE,
            }
            .build(),
        ]
    }

    fn rows(coins: &[Coin]) -> Vec<UtxoPageRow> {
        coins
            .iter()
            // SAFETY: every pointer in a `Coin` entry points into that coin's
            // own live buffers.
            .map(|c| {
                unsafe { UtxoPageRow::from_heal_row(&c.row) }.expect("golden rows have scripts")
            })
            .collect()
    }

    // ── Inventory page (Rust → Kotlin) ────────────────────────────────

    #[test]
    fn a_null_heal_page_with_a_non_zero_count_fails_closed() {
        // SAFETY: a null pointer is never dereferenced.
        assert!(
            unsafe { heal_page_rows(ptr::null(), 3) }.is_none(),
            "a null page claiming rows must not read as an empty page"
        );
        // SAFETY: as above; null with no rows is the engine's empty page.
        let empty = unsafe { heal_page_rows(ptr::null(), 0) }.expect("null/0 is an empty page");
        assert!(empty.is_empty());
        // Moving the buffers out of each coin leaves their heap storage,
        // and so the rows' pointers, where they were.
        let (page, _buffers): (Vec<TxoHealRowFFI>, Vec<_>) = golden_coins()
            .into_iter()
            .map(|c| (c.row, (c._address, c.script)))
            .unzip();
        // SAFETY: every row points into `_buffers`, alive for the call.
        let read =
            unsafe { heal_page_rows(page.as_ptr(), page.len()) }.expect("a non-null page is read");
        assert_eq!(read.len(), page.len());
    }

    #[test]
    fn should_fail_the_heal_page_when_a_row_has_a_null_script_with_a_length() {
        let (mut page, _buffers): (Vec<TxoHealRowFFI>, Vec<_>) = golden_coins()
            .into_iter()
            .map(|c| (c.row, (c._address, c.script)))
            .unzip();
        page[1].utxo.script_pubkey = ptr::null_mut();
        assert!(page[1].utxo.script_pubkey_len > 0);
        // SAFETY: every other pointer points into `_buffers`, alive for the
        // call; the null script is never dereferenced.
        assert!(
            unsafe { heal_page_rows(page.as_ptr(), page.len()) }.is_none(),
            "a row with a null script and a non-zero length must not heal with an empty script"
        );
    }

    #[test]
    fn inventory_page_serializes_to_the_golden_page() {
        let page = UtxoPage::new(rows(&golden_coins()), true);
        assert_eq!(
            serde_json::to_value(&page).expect("page serializes"),
            golden()["inventoryPage"],
            "the inventory page drifted from the golden fixture the Kotlin decoder is tested against"
        );
    }

    #[test]
    fn each_row_carries_the_engines_heal_verdict_unchanged() {
        let value = serde_json::to_value(UtxoPage::new(rows(&golden_coins()), true))
            .expect("page serializes");
        let verdicts: Vec<u64> = value["utxos"]
            .as_array()
            .expect("utxos is an array")
            .iter()
            .map(|row| {
                row["healVerdict"]
                    .as_u64()
                    .expect("healVerdict is a number")
            })
            .collect();
        assert_eq!(
            verdicts,
            [
                TXO_HEAL_VERDICT_ELIGIBLE,
                TXO_HEAL_VERDICT_ELIGIBLE,
                TXO_HEAL_VERDICT_INVALID,
                TXO_HEAL_VERDICT_IMMATURE
            ]
            .map(u64::from),
            "the shim passes the verdict through; it never decides one"
        );
    }

    #[test]
    fn a_last_page_reports_no_more_and_carries_no_cursor() {
        let last = UtxoPage::new(rows(&golden_coins()), false);
        let value = serde_json::to_value(&last).expect("page serializes");
        assert_eq!(value["hasMore"], serde_json::Value::Bool(false));
        assert_eq!(value["budgetSpent"], serde_json::Value::Bool(false));
        assert!(value.get("cursor").is_none(), "the run keeps its own place");
    }

    #[test]
    fn a_budget_spent_page_carries_no_rows() {
        let value = serde_json::to_value(UtxoPage::budget_spent()).expect("page serializes");
        assert_eq!(
            value,
            serde_json::json!({"utxos": [], "hasMore": false, "budgetSpent": true})
        );
    }

    // ── Classification queries (Kotlin → Rust) ────────────────────────

    fn golden_queries() -> serde_json::Value {
        golden()["outpointQueries"].clone()
    }

    #[test]
    fn golden_queries_decode_to_the_inventory_coins() {
        let parsed: Vec<OutpointQuery> =
            serde_json::from_value(golden_queries()).expect("golden queries deserialize");
        let coins = golden_coins();
        assert_eq!(parsed.len(), coins.len());

        for (q, coin) in parsed.iter().zip(&coins) {
            let e = coin.entry();
            // The tuple the store sends is the tuple the inventory emitted.
            assert_eq!(q.account, UtxoAccountTuple::from_entry(e));
            let (ffi, script) = q.to_ffi().expect("golden query converts");
            assert_eq!(ffi.type_tag, e.type_tag as u8);
            assert_eq!(ffi.standard_tag, e.standard_tag as u8);
            assert_eq!(ffi.index, e.index);
            assert_eq!(ffi.registration_index, e.registration_index);
            assert_eq!(ffi.key_class, e.key_class);
            assert_eq!(ffi.user_identity_id, e.user_identity_id);
            assert_eq!(ffi.friend_identity_id, e.friend_identity_id);
            assert_eq!(
                ffi.outpoint.txid, e.outpoint.txid,
                "same byte order both ways"
            );
            assert_eq!(ffi.outpoint.vout, e.outpoint.vout);
            assert_eq!(script, coin.script);
            assert!(
                ffi.script_pubkey.is_null(),
                "the caller fills the script pointer"
            );
        }
    }

    #[test]
    fn a_query_missing_any_required_field_fails_the_batch() {
        // Mirrors Kotlin's `FakeEngine.RUST_REQUIRED_QUERY_KEYS`: every field
        // without a serde default, zero-valued ones included (kotlinx drops a
        // property equal to its declared default, which once sent BIP44
        // account-0 queries without `standardTag`).
        for key in [
            "typeTag",
            "standardTag",
            "index",
            "registrationIndex",
            "keyClass",
            "txid",
            "vout",
            "scriptHex",
        ] {
            let mut batch = golden_queries();
            batch[0]
                .as_object_mut()
                .expect("query is an object")
                .remove(key);
            let err = serde_json::from_value::<Vec<OutpointQuery>>(batch)
                .err()
                .unwrap_or_else(|| panic!("a query without `{key}` must not deserialize"));
            assert!(
                err.to_string().contains(&format!("missing field `{key}`")),
                "{key}: {err}"
            );
        }
    }

    #[test]
    fn malformed_query_fields_are_rejected_by_name() {
        let dashpay = 3;
        let cases: [(&str, serde_json::Value, &str); 5] = [
            (
                "userIdentityId",
                "a1".repeat(31).into(),
                "outpoint query carries a malformed identity id",
            ),
            (
                "friendIdentityId",
                "zz".repeat(32).into(),
                "outpoint query carries a malformed identity id",
            ),
            (
                "txid",
                "60".repeat(31).into(),
                "outpoint query carries a malformed txid",
            ),
            (
                "txid",
                "6".repeat(64 + 1).into(),
                "outpoint query carries a malformed txid",
            ),
            (
                "scriptHex",
                "76a".into(),
                "outpoint query carries a malformed script",
            ),
        ];
        for (key, value, expected) in cases {
            let mut batch = golden_queries();
            batch[dashpay][key] = value;
            let parsed: Vec<OutpointQuery> =
                serde_json::from_value(batch).expect("still well-formed JSON");
            assert_eq!(
                parsed[dashpay].to_ffi().err(),
                Some(expected),
                "{key} must be rejected"
            );
        }
    }

    const WALLET_MANAGER_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/WalletManagerNative.kt"
    ));

    /// JNI binds an export by its name alone, so a Kotlin declaration that
    /// drifted from the export would hand it the wrong JVM values at run time.
    #[test]
    fn should_declare_the_recorded_recipient_calls_as_the_exports_take_them() {
        let types = |types: &[&str]| types.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        assert_eq!(
            kotlin_signature_in(
                WALLET_MANAGER_NATIVE_KT,
                "walletAssetLockPlatformAddressRecipients"
            ),
            (
                types(&["Long", "ByteArray", "Int"]),
                "ByteArray?".to_string()
            )
        );
        assert_eq!(
            kotlin_signature_in(
                WALLET_MANAGER_NATIVE_KT,
                "walletResumeFundFromAssetLockToRecordedRecipients"
            ),
            (
                types(&[
                    "Long",
                    "ByteArray",
                    "Int",
                    "Long",
                    "Long",
                    "Array<String?>?"
                ]),
                "ByteArray".to_string()
            )
        );
        assert_eq!(
            kotlin_signature_in(WALLET_MANAGER_NATIVE_KT, "walletExternalFundingIsUnpayable"),
            (types(&["Long", "ByteArray", "Int"]), "Boolean".to_string())
        );
        assert_eq!(
            kotlin_signature_in(
                WALLET_MANAGER_NATIVE_KT,
                "walletRefundUnpayableExternalFunding"
            ),
            (
                types(&[
                    "Long",
                    "ByteArray",
                    "Int",
                    "ByteArray",
                    "Long",
                    "Long",
                    "Array<String?>?"
                ]),
                "ByteArray".to_string()
            )
        );
    }

    /// A recorded recipient crosses with its address's own length: a P2PKH
    /// one 21 bytes, a P2PQKH one all 33, with the padding of the fixed-width
    /// FFI field left out, and the remainder without an amount. A row
    /// claiming more bytes than the field holds is refused.
    #[test]
    fn should_carry_recorded_recipients_with_their_own_address_length() {
        use platform_wallet_ffi::AssetLockPlatformAddressRecipientFFI as Recipient;
        let recipient = |storage: &[u8], amount: Option<u64>| {
            let mut address = [0u8; 33];
            address[..storage.len()].copy_from_slice(storage);
            Recipient {
                address,
                address_len: storage.len() as u8,
                has_amount: amount.is_some(),
                amount_credits: amount.unwrap_or(0),
            }
        };
        let p2pkh = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]).to_bytes();
        assert_eq!(
            recorded_recipient_rows(&[
                recipient(&p2pkh, Some(1_000_000)),
                recipient(&p2pqkh, Some(5)),
                recipient(&p2pqkh, None),
            ]),
            Some(vec![
                (p2pkh, Some(1_000_000)),
                (p2pqkh.clone(), Some(5)),
                (p2pqkh.clone(), None),
            ])
        );
        let mut overlong = recipient(&p2pqkh, None);
        overlong.address_len = 34;
        assert_eq!(recorded_recipient_rows(&[overlong]), None);
    }

    #[test]
    fn should_route_each_fund_scope_to_its_own_ffi() {
        let owned: FundFromAssetLockFfi =
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_signer;
        let external: FundFromAssetLockFfi =
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_external_signer;
        assert_ne!(owned as usize, external as usize);
        assert_eq!(
            fund_ffi_for(FundRecipientScope::Owned) as usize,
            owned as usize
        );
        assert_eq!(
            fund_ffi_for(FundRecipientScope::External) as usize,
            external as usize
        );
    }

    #[test]
    fn should_route_each_resume_scope_to_its_own_ffi() {
        let owned: ResumeFundFromAssetLockFfi =
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_signer;
        let external: ResumeFundFromAssetLockFfi =
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_external_signer;
        assert_ne!(owned as usize, external as usize);
        assert_eq!(
            resume_ffi_for(FundRecipientScope::Owned) as usize,
            owned as usize
        );
        assert_eq!(
            resume_ffi_for(FundRecipientScope::External) as usize,
            external as usize
        );
    }

    #[test]
    fn should_route_each_typed_fund_scope_to_its_own_ffi() {
        let owned: FundFromAssetLockTypedFfi =
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_signer_typed;
        let external: FundFromAssetLockTypedFfi =
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_external_signer_typed;
        assert_ne!(owned as usize, external as usize);
        assert_eq!(
            fund_typed_ffi_for(FundRecipientScope::Owned) as usize,
            owned as usize
        );
        assert_eq!(
            fund_typed_ffi_for(FundRecipientScope::External) as usize,
            external as usize
        );
    }

    #[test]
    fn should_route_each_typed_resume_scope_to_its_own_ffi() {
        let owned: ResumeFundFromAssetLockTypedFfi =
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_signer_typed;
        let external: ResumeFundFromAssetLockTypedFfi =
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed;
        assert_ne!(owned as usize, external as usize);
        assert_eq!(
            resume_typed_ffi_for(FundRecipientScope::Owned) as usize,
            owned as usize
        );
        assert_eq!(
            resume_typed_ffi_for(FundRecipientScope::External) as usize,
            external as usize
        );
    }

    /// The evidence forms of the two scopes have the same pointer type, so a swapped arm would
    /// compile and fund under the other recipient rule: hold each scope to its own function.
    #[test]
    fn should_route_each_typed_fund_scope_to_its_own_evidence_ffi() {
        let owned: FundFromAssetLockTypedEvidenceFfi =
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_signer_typed_with_wait_result;
        let external: FundFromAssetLockTypedEvidenceFfi =
            platform_wallet_ffi::platform_address_wallet_fund_from_asset_lock_external_signer_typed_with_wait_result;
        assert_ne!(owned as usize, external as usize);
        assert_eq!(
            fund_typed_evidence_ffi_for(FundRecipientScope::Owned) as usize,
            owned as usize
        );
        assert_eq!(
            fund_typed_evidence_ffi_for(FundRecipientScope::External) as usize,
            external as usize
        );
    }

    /// [`should_route_each_typed_fund_scope_to_its_own_evidence_ffi`] for the resume.
    #[test]
    fn should_route_each_typed_resume_scope_to_its_own_evidence_ffi() {
        let owned: ResumeFundFromAssetLockTypedEvidenceFfi =
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_signer_typed_with_wait_result;
        let external: ResumeFundFromAssetLockTypedEvidenceFfi =
            platform_wallet_ffi::platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed_with_wait_result;
        assert_ne!(owned as usize, external as usize);
        assert_eq!(
            resume_typed_evidence_ffi_for(FundRecipientScope::Owned) as usize,
            owned as usize
        );
        assert_eq!(
            resume_typed_evidence_ffi_for(FundRecipientScope::External) as usize,
            external as usize
        );
    }

    /// Encode rows the way Kotlin's `encodeWithdrawalInputs` does.
    fn blob(rows: &[(u8, [u8; 20], i64)]) -> Vec<u8> {
        let mut out = (rows.len() as u32).to_be_bytes().to_vec();
        for (address_type, hash, credits) in rows {
            out.push(*address_type);
            out.extend_from_slice(hash);
            out.extend_from_slice(&credits.to_be_bytes());
        }
        out
    }

    #[test]
    fn should_decode_inputs_in_blob_order() {
        let rows = decode_withdrawal_inputs(&blob(&[(0, [7u8; 20], 1_000), (0, [3u8; 20], 2_000)]))
            .expect("valid blob");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].address.address_type, 0);
        assert_eq!(rows[0].address.hash, [7u8; 20]);
        assert_eq!(rows[0].balance, 1_000);
        assert_eq!(rows[1].address.hash, [3u8; 20]);
        assert_eq!(rows[1].balance, 2_000);
    }

    #[test]
    fn should_pass_policy_checks_through_to_their_owners() {
        // An empty list (rs-platform-wallet), P2SH (rs-platform-wallet-ffi)
        // and zero credits (rs-dpp) are each rejected by their owner, not here.
        assert!(decode_withdrawal_inputs(&blob(&[]))
            .expect("marshals")
            .is_empty());
        let rows = decode_withdrawal_inputs(&blob(&[(1, [0u8; 20], 0)])).expect("marshals");
        assert_eq!(rows[0].address.address_type, 1);
        assert_eq!(rows[0].balance, 0);
    }

    #[test]
    fn should_reject_negative_withdrawal_input_credits() {
        assert!(decode_withdrawal_inputs(&blob(&[(0, [0u8; 20], -1)])).is_err());
        assert!(decode_withdrawal_inputs(&blob(&[(0, [0u8; 20], i64::MIN)])).is_err());
    }

    #[test]
    fn should_accept_the_largest_positive_withdrawal_input_credits() {
        let rows = decode_withdrawal_inputs(&blob(&[(0, [0u8; 20], i64::MAX)])).expect("valid");
        assert_eq!(rows[0].balance, i64::MAX as u64);
    }

    #[test]
    fn should_reject_a_withdrawal_inputs_blob_with_bad_framing() {
        assert!(decode_withdrawal_inputs(&[]).is_err());
        assert!(decode_withdrawal_inputs(&[0, 0, 0]).is_err());
        let mut short = blob(&[(0, [0u8; 20], 5)]);
        short.pop();
        assert!(decode_withdrawal_inputs(&short).is_err());
        // Bytes after the last row are ignored, as on every credit-row route.
        let mut long = blob(&[(0, [0u8; 20], 5)]);
        long.push(0);
        assert_eq!(decode_withdrawal_inputs(&long).expect("valid").len(), 1);
        // A header claiming more rows than the body holds must not allocate.
        assert!(decode_withdrawal_inputs(&u32::MAX.to_be_bytes()).is_err());
    }

    #[test]
    fn should_decode_transfer_outputs_with_zeroed_request_metadata() {
        let outputs =
            decode_transfer_outputs(&blob(&[(0, [7u8; 20], 1_000), (0, [3u8; 20], 2_000)]))
                .expect("valid blob");
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0].address.address_type, 0);
        assert_eq!(outputs[0].address.hash, [7u8; 20]);
        assert_eq!(outputs[0].balance, 1_000);
        assert_eq!(outputs[1].address.hash, [3u8; 20]);
        assert_eq!(outputs[1].balance, 2_000);
        for out in &outputs {
            assert_eq!(
                (
                    out.nonce,
                    out.account_index,
                    out.address_index,
                    out.as_of_height
                ),
                (0, 0, 0, 0)
            );
        }
    }

    #[test]
    fn should_reject_malformed_or_negative_transfer_outputs() {
        assert!(decode_transfer_outputs(&[0, 0, 0]).is_err());
        let mut short = blob(&[(0, [0u8; 20], 5)]);
        short.pop();
        assert!(decode_transfer_outputs(&short).is_err());
        assert!(decode_transfer_outputs(&u32::MAX.to_be_bytes()).is_err());
        let err = decode_transfer_outputs(&blob(&[(0, [0u8; 20], -1)])).unwrap_err();
        assert!(err.starts_with("outputs blob"), "{err}");
    }

    mod until_handed_over {
        use std::cell::Cell;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use super::super::{has_out_slot, until_held_handed_over, UntilHandedOver};

        /// A begin claim or a held-verdicts token (`until_held_handed_over`)
        /// not handed to Kotlin is released once.
        #[test]
        fn an_unreturned_claim_is_released_once_on_drop() {
            let released = Cell::new(0);
            drop(UntilHandedOver::new(|| released.set(released.get() + 1)));
            assert_eq!(released.get(), 1);
        }

        #[test]
        fn an_unsent_null_held_token_frees_nothing() {
            // The native free is a no-op on null, which is what an errored
            // held read leaves behind.
            drop(until_held_handed_over(std::ptr::null_mut()));
        }

        #[test]
        fn a_claim_handed_to_kotlin_is_not_released() {
            let released = Cell::new(0);
            UntilHandedOver::new(|| released.set(released.get() + 1)).hand_over();
            assert_eq!(released.get(), 0);
        }

        #[test]
        fn a_panic_before_the_hand_over_releases_the_claim() {
            let released = AtomicUsize::new(0);
            let unwound = std::panic::catch_unwind(|| {
                let _claim = UntilHandedOver::new(|| {
                    released.fetch_add(1, Ordering::SeqCst);
                });
                panic!("writing outStart failed");
            });
            assert!(unwound.is_err());
            assert_eq!(
                released.load(Ordering::SeqCst),
                1,
                "released while unwinding"
            );
        }

        #[test]
        fn an_out_array_needs_one_slot() {
            assert!(has_out_slot(Ok(1)));
            assert!(has_out_slot(Ok(2)));
            assert!(
                !has_out_slot(Ok(0)),
                "an empty array is refused before the claim"
            );
            assert!(!has_out_slot(Err(jni::errors::Error::NullPtr("array"))));
        }
    }
}
