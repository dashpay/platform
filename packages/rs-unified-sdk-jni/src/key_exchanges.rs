//! JNI bridge for DashPay's contact requests through a key exchange (protocol
//! version 16) and for the host's secure store the wallet asks for the key
//! the exchanges' secrets are wrapped under
//! (`platform-wallet-ffi/src/key_exchange_secret_store.rs`).
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.KeyExchangesNative`,
//! with the `NativeKeyExchangeSecretStoreBridge` that `KeyExchangeSecretStore`
//! implements over the Android Keystore. Mirrors Swift's
//! `KeyExchangeContactRequests.swift` and `KeyExchangeSecretStore.swift`.

use crate::dashpay::release_contact_request_handles;
use crate::support::{guard, take_pwffi_error, JVM};
use jni::objects::{GlobalRef, JClass, JObject};
use jni::sys::{jint, jlong, jlongArray};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    dash_sdk_key_exchange_secret_store_create, dash_sdk_key_exchange_secret_store_destroy,
    platform_wallet_forget_key_exchange_wrapping_key,
    platform_wallet_sync_private_contact_requests_v2, ContactRequestHandleArray,
    KeyExchangeSecretStoreHandle, KeyExchangeSecretStoreVTable,
    PrivateContactRequestV2SyncReportFFI, KEY_EXCHANGE_SECRET_STORE_FAILED,
    KEY_EXCHANGE_SECRET_STORE_FOUND,
};
use rs_sdk_ffi::MnemonicResolverHandle;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use zeroize::Zeroizing;

/// The length of a wallet id and of a wrapping key, as the callbacks' contract
/// fixes them.
const KEY_LEN: usize = 32;

/// The two methods of `NativeKeyExchangeSecretStoreBridge` the trampolines
/// call.
const READ_METHOD: &str = "readWrappingKey";
const WRITE_METHOD: &str = "writeWrappingKey";

/// Their signature: the wallet id, the 32-byte key buffer, and one of the
/// `KEY_EXCHANGE_SECRET_STORE_*` codes back.
const SECRET_STORE_DESCRIPTOR: &str = "([B[B)I";

struct KotlinSecretStoreCtx {
    bridge: GlobalRef,
}

/// Calls `method` of the Kotlin store behind `context` for a wallet, with a
/// Java buffer holding `key`, and returns its code; `key` then holds what the
/// store left in the buffer. The buffer, the only copy of the key made on the
/// JVM here, is zeroed before this returns. Anything but an answer (no JVM, an
/// exception, a panic) is `KEY_EXCHANGE_SECRET_STORE_FAILED`. Never unwinds.
///
/// # Safety
/// `context` is a live [`KotlinSecretStoreCtx`] or null, and `wallet_id`
/// points at 32 readable bytes or is null.
unsafe fn ask_store(
    context: *mut c_void,
    wallet_id: *const u8,
    method: &str,
    key: &mut Zeroizing<[u8; KEY_LEN]>,
) -> u8 {
    let answered = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() || wallet_id.is_null() {
            return None;
        }
        let ctx = &*(context as *const KotlinSecretStoreCtx);
        let mut env = JVM.get()?.attach_current_thread_as_daemon().ok()?;
        let answer = env.with_local_frame(16, |env| -> Result<jint, jni::errors::Error> {
            let wallet_id =
                env.byte_array_from_slice(std::slice::from_raw_parts(wallet_id, KEY_LEN))?;
            let buffer = env.byte_array_from_slice(key.as_ref())?;
            let code = env
                .call_method(
                    ctx.bridge.as_obj(),
                    method,
                    SECRET_STORE_DESCRIPTOR,
                    &[(&wallet_id).into(), (&buffer).into()],
                )
                .and_then(|code| code.i());
            if code.is_err() {
                // No array call is allowed while an exception is pending, and
                // the buffer has to be zeroed whatever the store did
                let _ = env.exception_clear();
            }
            let mut left = Zeroizing::new([0i8; KEY_LEN]);
            let read = env.get_byte_array_region(&buffer, 0, left.as_mut());
            env.set_byte_array_region(&buffer, 0, &[0i8; KEY_LEN])?;
            read?;
            for (byte, left) in key.iter_mut().zip(left.iter()) {
                *byte = *left as u8;
            }
            code
        });
        if answer.is_err() {
            let _ = env.exception_clear();
        }
        answer.ok()
    }));
    store_code(answered.ok().flatten())
}

/// The store's answer as the FFI takes it. An answer that is no code of the
/// contract, or none, is a failure of the store, never a key.
fn store_code(answered: Option<jint>) -> u8 {
    answered
        .and_then(|code| u8::try_from(code).ok())
        .filter(|code| *code <= KEY_EXCHANGE_SECRET_STORE_FAILED)
        .unwrap_or(KEY_EXCHANGE_SECRET_STORE_FAILED)
}

unsafe extern "C" fn read_trampoline(
    context: *mut c_void,
    wallet_id: *const u8,
    out_key: *mut u8,
) -> u8 {
    if out_key.is_null() {
        return KEY_EXCHANGE_SECRET_STORE_FAILED;
    }
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    let code = ask_store(context, wallet_id, READ_METHOD, &mut key);
    if code == KEY_EXCHANGE_SECRET_STORE_FOUND {
        ptr::copy_nonoverlapping(key.as_ptr(), out_key, KEY_LEN);
    }
    code
}

unsafe extern "C" fn write_trampoline(
    context: *mut c_void,
    wallet_id: *const u8,
    key: *const u8,
) -> u8 {
    if key.is_null() {
        return KEY_EXCHANGE_SECRET_STORE_FAILED;
    }
    let mut copy = Zeroizing::new([0u8; KEY_LEN]);
    ptr::copy_nonoverlapping(key, copy.as_mut_ptr(), KEY_LEN);
    ask_store(context, wallet_id, WRITE_METHOD, &mut copy)
}

unsafe extern "C" fn release_trampoline(context: *mut c_void) {
    if context.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let ctx = Box::from_raw(context as *mut KotlinSecretStoreCtx);
        if let Some(vm) = JVM.get() {
            // Dropping the GlobalRef needs the thread attached
            let _ = vm.attach_current_thread_as_daemon();
        }
        drop(ctx);
    }));
}

/// Create a secret store handle backed by a Kotlin
/// `NativeKeyExchangeSecretStoreBridge`; release it with
/// [`Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_destroySecretStore`].
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_createSecretStore(
    mut env: JNIEnv,
    _class: JClass,
    bridge: JObject,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Ok(bridge) = env.new_global_ref(&bridge) else {
            return 0;
        };
        let context = Box::into_raw(Box::new(KotlinSecretStoreCtx { bridge })) as *mut c_void;
        // Never null: both callbacks are given
        unsafe {
            dash_sdk_key_exchange_secret_store_create(KeyExchangeSecretStoreVTable {
                context,
                read_wrapping_key: Some(read_trampoline),
                write_wrapping_key: Some(write_trampoline),
                release: Some(release_trampoline),
            }) as jlong
        }
    })
}

/// Destroy a handle from `createSecretStore`, dropping the Kotlin bridge
/// reference once. Safe on 0. No call using the handle may be in flight.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_destroySecretStore(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    guard(&mut env, (), |_| unsafe {
        dash_sdk_key_exchange_secret_store_destroy(handle as *mut KeyExchangeSecretStoreHandle)
    });
}

/// The longs [`Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_syncContactRequests`]
/// returns, in the order `Dashpay.KeyExchangeContactSyncResult.of` reads them:
/// the requests now tracked that were not before, then the report's counts in
/// its own order, and last whether the secure store was locked (1) or not (0).
fn contact_sync_longs(requests: usize, report: &PrivateContactRequestV2SyncReportFFI) -> [i64; 11] {
    let count = |count: u64| i64::try_from(count).unwrap_or(i64::MAX);
    [
        i64::try_from(requests).unwrap_or(i64::MAX),
        count(report.entries_read),
        count(report.requests_opened),
        count(report.requests_rejected),
        count(report.entries_not_yet),
        count(report.entries_not_served),
        i64::from(report.buckets_read_count),
        i64::from(report.identities_waiting_count),
        i64::from(report.unpersisted_identity_count),
        i64::from(report.identities_replaced_count),
        i64::from(report.wrapping_key_unavailable),
    ]
}

/// Read DashPay's contact requests through a key exchange for every identity
/// of the wallet (bridges `platform_wallet_sync_private_contact_requests_v2`,
/// which reads the key exchanges first). What it tracks reaches Room through
/// the persister, so the request handles are released here. Returns the
/// counters of [`contact_sync_longs`]. Blocking (network).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_syncContactRequests(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    core_signer_handle: jlong,
    secret_store_handle: jlong,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut requests = ContactRequestHandleArray::empty();
        let mut report = PrivateContactRequestV2SyncReportFFI::default();
        let result = unsafe {
            platform_wallet_sync_private_contact_requests_v2(
                wallet_handle as Handle,
                core_signer_handle as *mut MnemonicResolverHandle,
                secret_store_handle as *const KeyExchangeSecretStoreHandle,
                &mut requests,
                &mut report,
            )
        };
        // Empty on every failure, so releasing it first is safe on both paths
        let requests = unsafe { release_contact_request_handles(&mut requests) };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let longs = contact_sync_longs(requests, &report);
        let Ok(out) = env.new_long_array(longs.len() as i32) else {
            return ptr::null_mut();
        };
        if env.set_long_array_region(&out, 0, &longs).is_err() {
            return ptr::null_mut();
        }
        out.into_raw()
    })
}

/// Drop the wrapping key Rust holds for the wallet's session (bridges
/// `platform_wallet_forget_key_exchange_wrapping_key`): the next read asks the
/// secure store for it again.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_forgetWrappingKey(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) {
    guard(&mut env, (), |env| {
        take_pwffi_error(
            env,
            platform_wallet_forget_key_exchange_wrapping_key(wallet_handle as Handle),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision_proposals::tests::kotlin_signature_in;
    use platform_wallet_ffi::{
        KEY_EXCHANGE_READ_BLOCKED, KEY_EXCHANGE_SECRET_STORE_LOCKED,
        KEY_EXCHANGE_SECRET_STORE_NOT_FOUND, KEY_EXCHANGE_SECRET_STORE_STORED,
    };

    const KEY_EXCHANGES_NATIVE_KT: &str = include_str!(
        "../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/KeyExchangesNative.kt"
    );

    /// JNI binds an export by its name alone, so a drifted Kotlin declaration would pass the
    /// wrong values at run time.
    #[test]
    fn should_declare_the_exports_in_kotlin_as_they_are_taken() {
        let signature = |name| kotlin_signature_in(KEY_EXCHANGES_NATIVE_KT, name);
        let longs = |count| vec!["Long".to_string(); count];
        assert_eq!(
            signature("createSecretStore"),
            (
                vec!["NativeKeyExchangeSecretStoreBridge".to_string()],
                "Long".to_string()
            )
        );
        assert_eq!(
            signature("destroySecretStore"),
            (longs(1), "Unit".to_string())
        );
        assert_eq!(
            signature("syncContactRequests"),
            (longs(3), "LongArray?".to_string())
        );
        assert_eq!(
            signature("forgetWrappingKey"),
            (longs(1), "Unit".to_string())
        );
    }

    /// The bridge's two methods, looked up by name and [`SECRET_STORE_DESCRIPTOR`], and the codes
    /// they answer with.
    #[test]
    fn should_declare_the_store_in_kotlin_as_the_trampolines_call_it() {
        for declaration in [
            format!("abstract fun {READ_METHOD}(walletId: ByteArray, out: ByteArray): Int"),
            format!("abstract fun {WRITE_METHOD}(walletId: ByteArray, key: ByteArray): Int"),
            format!("const val STORE_FOUND: Int = {KEY_EXCHANGE_SECRET_STORE_FOUND}"),
            format!("const val STORE_STORED: Int = {KEY_EXCHANGE_SECRET_STORE_STORED}"),
            format!("const val STORE_NOT_FOUND: Int = {KEY_EXCHANGE_SECRET_STORE_NOT_FOUND}"),
            format!("const val STORE_LOCKED: Int = {KEY_EXCHANGE_SECRET_STORE_LOCKED}"),
            format!("const val STORE_FAILED: Int = {KEY_EXCHANGE_SECRET_STORE_FAILED}"),
        ] {
            assert!(
                KEY_EXCHANGES_NATIVE_KT.contains(&declaration),
                "{declaration}"
            );
        }
    }

    #[test]
    fn should_take_only_the_contracts_codes_from_the_store() {
        for code in 0..=KEY_EXCHANGE_SECRET_STORE_FAILED {
            assert_eq!(store_code(Some(code.into())), code);
        }
        for answered in [None, Some(-1), Some(4), Some(256)] {
            assert_eq!(store_code(answered), KEY_EXCHANGE_SECRET_STORE_FAILED);
        }
    }

    #[test]
    fn should_fail_a_callback_with_a_null_pointer_and_write_no_key() {
        let wallet_id = [1u8; KEY_LEN];
        let mut key = [7u8; KEY_LEN];
        unsafe {
            assert_eq!(
                read_trampoline(ptr::null_mut(), wallet_id.as_ptr(), key.as_mut_ptr()),
                KEY_EXCHANGE_SECRET_STORE_FAILED
            );
            assert_eq!(key, [7u8; KEY_LEN]);
            assert_eq!(
                read_trampoline(ptr::null_mut(), wallet_id.as_ptr(), ptr::null_mut()),
                KEY_EXCHANGE_SECRET_STORE_FAILED
            );
            assert_eq!(
                write_trampoline(ptr::null_mut(), wallet_id.as_ptr(), ptr::null()),
                KEY_EXCHANGE_SECRET_STORE_FAILED
            );
            release_trampoline(ptr::null_mut());
        }
    }

    #[test]
    fn should_lay_out_the_counters_in_the_order_kotlin_reads() {
        let report = PrivateContactRequestV2SyncReportFFI {
            entries_read: 2,
            requests_opened: 3,
            requests_rejected: 4,
            entries_not_yet: 5,
            entries_not_served: u64::MAX,
            buckets_read_count: 7,
            identities_waiting_count: 8,
            unpersisted_identity_count: 9,
            identities_replaced_count: 10,
            wrapping_key_unavailable: true,
            // Not among the longs yet
            disposition: KEY_EXCHANGE_READ_BLOCKED,
        };
        assert_eq!(
            contact_sync_longs(1, &report),
            [1, 2, 3, 4, 5, i64::MAX, 7, 8, 9, 10, 1]
        );
        assert_eq!(contact_sync_longs(0, &Default::default()), [0; 11]);
    }
}
