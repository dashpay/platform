//! JNI bridge for DashPay's contact requests through a key exchange (protocol
//! version 16: reading, routing, sending and accepting them, from
//! `platform-wallet-ffi/src/key_exchange_contact_requests.rs`) and for the
//! host's secure store the wallet asks for the key
//! the exchanges' secrets are wrapped under
//! (`platform-wallet-ffi/src/key_exchange_secret_store.rs`).
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.KeyExchangesNative`,
//! with the `NativeKeyExchangeSecretStoreBridge` that `KeyExchangeSecretStore`
//! implements over the Android Keystore. Mirrors Swift's
//! `KeyExchangeContactRequests.swift` and `KeyExchangeSecretStore.swift`.

use crate::dashpay::{read_id32, release_contact_request_handles};
use crate::support::{guard, take_pwffi_error, throw_sdk_exception, JVM};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject};
use jni::sys::{jboolean, jint, jlong, jlongArray};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    dash_sdk_key_exchange_secret_store_create, dash_sdk_key_exchange_secret_store_destroy,
    managed_identity_is_key_exchange_request_pending,
    platform_wallet_forget_key_exchange_wrapping_key, platform_wallet_get_contact_request_route,
    platform_wallet_manager_get_latest_contact_requests,
    platform_wallet_manager_get_latest_contact_requests_with,
    platform_wallet_sync_private_contact_requests_v2, ContactRequestHandleArray,
    KeyExchangeSecretStoreHandle, KeyExchangeSecretStoreVTable, LatestContactRequestsFFI,
    PrivateContactRequestV2SyncReportFFI, KEY_EXCHANGE_SECRET_STORE_FAILED,
    KEY_EXCHANGE_SECRET_STORE_FOUND,
};
use rs_sdk_ffi::MnemonicResolverHandle;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use zeroize::Zeroizing;

#[cfg(feature = "shielded")]
use {
    crate::dashpay::opt_jstring_to_cstring,
    crate::narrow::{jint_u32, jint_u8},
    crate::support::{contact_send_longs, hand_back_sent_request},
    crate::wait_result::{wanted_into, WaitResultOut},
    jni::objects::{JObjectArray, JString},
    platform_wallet_ffi::{
        platform_wallet_manager_accept_contact_request_v2_with_wait_result,
        platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result,
        platform_wallet_manager_send_private_contact_request_v2_with_wait_result,
    },
};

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
/// its own order, whether the secure store was locked (1) or not (0), and last
/// the read's disposition, one of the C interface's `KEY_EXCHANGE_READ_*`
/// numbers.
fn contact_sync_longs(requests: usize, report: &PrivateContactRequestV2SyncReportFFI) -> [i64; 12] {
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
        i64::from(report.disposition),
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

/// How `identityId` sends a contact request to `contactId` now, or replies to
/// one from it, as one of the C interface's `CONTACT_REQUEST_ROUTE_*` numbers
/// (bridges `platform_wallet_get_contact_request_route`). A null `contactId`
/// asks for the identity's own side only. Blocking (network). -1 with an
/// exception pending.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_contactRequestRoute(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    contact_id: JByteArray,
) -> jint {
    guard(&mut env, -1, |env| {
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return -1;
        };
        let contact = if contact_id.is_null() {
            None
        } else {
            let Some(contact) = read_id32(env, &contact_id, "contactId") else {
                return -1;
            };
            Some(contact)
        };
        let mut route = 0u8;
        let result = unsafe {
            platform_wallet_get_contact_request_route(
                wallet_handle as Handle,
                identity.as_ptr(),
                contact.as_ref().map_or(ptr::null(), |id| id.as_ptr()),
                &mut route,
            )
        };
        if take_pwffi_error(env, result) {
            return -1;
        }
        jint::from(route)
    })
}

/// Whether a contact request through a key exchange to `contactId` is being
/// paid for, or was and is not read back yet, off a managed-identity handle,
/// which is a snapshot (bridges
/// `managed_identity_is_key_exchange_request_pending`). False with an
/// exception pending.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_managedIdentityContactRequestPending(
    mut env: JNIEnv,
    _class: JClass,
    identity_handle: jlong,
    contact_id: JByteArray,
) -> jboolean {
    guard(&mut env, jboolean::from(false), |env| {
        let Some(contact) = read_id32(env, &contact_id, "contactId") else {
            return jboolean::from(false);
        };
        let mut pending = false;
        let result = unsafe {
            managed_identity_is_key_exchange_request_pending(
                identity_handle as Handle,
                contact.as_ptr(),
                &mut pending,
            )
        };
        if take_pwffi_error(env, result) {
            return jboolean::from(false);
        }
        jboolean::from(pending)
    })
}

/// The longs [`Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_latestContactRequests`]
/// returns: the kind of the latest request sent and of the latest received (the
/// C interface's `LATEST_CONTACT_REQUEST_*` numbers), then whether another one
/// can follow (`KEY_EXCHANGE_ROTATION_*`).
fn latest_contact_longs(latest: &LatestContactRequestsFFI) -> [i64; 3] {
    [latest.sent, latest.received, latest.rotation].map(i64::from)
}

/// Which kind of contact request went each way last between `identityId`, an
/// identity of the wallet, and `contactId`, and whether another one can follow
/// through a key exchange (bridges
/// `platform_wallet_manager_get_latest_contact_requests`). Local, but it waits
/// while the shielded store is written. Returns the longs of
/// [`latest_contact_longs`]. Null with an exception pending.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_latestContactRequests(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    identity_id: JByteArray,
    contact_id: JByteArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contact) = read_id32(env, &contact_id, "contactId") else {
            return ptr::null_mut();
        };
        let mut latest = LatestContactRequestsFFI::default();
        let result = unsafe {
            platform_wallet_manager_get_latest_contact_requests(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                identity.as_ptr(),
                contact.as_ptr(),
                &mut latest,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        long_array(env, &latest_contact_longs(&latest))
    })
}

/// [`Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_latestContactRequests`] for many
/// contacts in one call: `contactIds` holds their ids of 32 bytes back to back (bridges
/// `platform_wallet_manager_get_latest_contact_requests_with`). Returns the longs of
/// [`latest_contact_longs`] for each, in their order. Null with an exception pending.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_latestContactRequestsWith(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    identity_id: JByteArray,
    contact_ids: JByteArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contacts) = read_ids32(env, &contact_ids, "contactIds") else {
            return ptr::null_mut();
        };
        let mut latest = vec![LatestContactRequestsFFI::default(); contacts.len()];
        let result = unsafe {
            platform_wallet_manager_get_latest_contact_requests_with(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                identity.as_ptr(),
                contacts.as_ptr(),
                contacts.len(),
                latest.as_mut_ptr(),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let longs: Vec<i64> = latest.iter().flat_map(latest_contact_longs).collect();
        long_array(env, &longs)
    })
}

/// The ids `ids` holds, 32 bytes each, back to back. `None` with an exception pending when it is null
/// or not a whole number of them.
fn read_ids32(env: &mut JNIEnv, ids: &JByteArray, field: &str) -> Option<Vec<[u8; 32]>> {
    if ids.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} must not be null"));
        return None;
    }
    let ids = env.convert_byte_array(ids).ok()?;
    let (whole, rest) = ids.as_chunks::<32>();
    if !rest.is_empty() {
        let len = ids.len();
        let refusal = format!("{field} must be ids of 32 bytes each, got {len} bytes");
        throw_sdk_exception(env, 1, &refusal);
        return None;
    }
    Some(whole.to_vec())
}

/// `longs` as a Java array, or null with an exception pending.
fn long_array(env: &mut JNIEnv, longs: &[i64]) -> jlongArray {
    env.new_long_array(longs.len() as i32)
        .and_then(|out| {
            env.set_long_array_region(&out, 0, longs)?;
            Ok(out.into_raw())
        })
        .unwrap_or(ptr::null_mut())
}

/// Send a contact request through a key exchange, paid from `account`'s
/// shielded notes (bridges
/// `platform_wallet_manager_send_private_contact_request_v2_with_wait_result`). `intent` is one
/// of the C interface's `KEY_EXCHANGE_REQUEST_INTENT_*` numbers and
/// `accountLabel` may be null. Blocks for the Halo 2 proof. Returns the longs
/// of [`crate::support::contact_send_longs`]; destroy the `ContactRequest` handle with
/// `TokensNative.contactRequestDestroy`. Null with an exception pending.
///
/// Calls `platform_wallet_manager_send_private_contact_request_v2_with_wait_result`: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success (`wait_result.rs`). Renamed
/// from `sendContactRequest` when the evidence slot was added, so a stale native library fails with
/// `UnsatisfiedLinkError` instead of receiving mismatched arguments.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_sendContactRequestV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    secret_store_handle: jlong,
    account: jint,
    sender_identity_id: JByteArray,
    recipient_identity_id: JByteArray,
    intent: jint,
    account_label: JString,
    wait_result_out: JObjectArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let Some(account) = jint_u32(env, account, "account") else {
            return ptr::null_mut();
        };
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(sender) = read_id32(env, &sender_identity_id, "senderIdentityId") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_id32(env, &recipient_identity_id, "recipientIdentityId") else {
            return ptr::null_mut();
        };
        // Which numbers are an intent is the C interface's to say
        let Some(intent) = jint_u8(env, intent, "intent") else {
            return ptr::null_mut();
        };
        let Ok(label) = opt_jstring_to_cstring(env, "accountLabel", &account_label) else {
            return ptr::null_mut();
        };
        let mut request: Handle = 0;
        let mut outcome = 0u8;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_send_private_contact_request_v2_with_wait_result(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                secret_store_handle as *const KeyExchangeSecretStoreHandle,
                account,
                sender.as_ptr(),
                recipient.as_ptr(),
                intent,
                label.as_ref().map_or(ptr::null(), |label| label.as_ptr()),
                &mut request,
                &mut outcome,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let sent = hand_back_sent_request(env, &contact_send_longs(request, outcome));
        evidence.deliver(env, &wait_result_out);
        sent
    })
}

/// Send a first contact request through a key exchange to `recipientIdentityId`,
/// the owner of the scanned contact code `code`, paid from `account`'s shielded
/// notes (bridges
/// `platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result`). Returns
/// and fails as [`Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_sendContactRequestV2`]
/// does. Whether it carries a proof that it came from the code is
/// `TokensNative.contactRequestHasContactCodeProof`.
///
/// `recipientIdentityId` is the identity the user was asked about. Where the
/// code's username belongs to another one by now, it throws with code 86 and
/// nothing was sent or paid.
///
/// Calls `platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result`: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success (`wait_result.rs`). Renamed
/// from `sendContactRequestFromCode` when the evidence slot was added, so a stale native library fails with
/// `UnsatisfiedLinkError` instead of receiving mismatched arguments.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_sendContactRequestFromCodeV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    secret_store_handle: jlong,
    account: jint,
    sender_identity_id: JByteArray,
    recipient_identity_id: JByteArray,
    code: JString,
    wait_result_out: JObjectArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let Some(account) = jint_u32(env, account, "account") else {
            return ptr::null_mut();
        };
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(sender) = read_id32(env, &sender_identity_id, "senderIdentityId") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_id32(env, &recipient_identity_id, "recipientIdentityId") else {
            return ptr::null_mut();
        };
        // A null one is the C interface's to refuse
        let Ok(code) = opt_jstring_to_cstring(env, "code", &code) else {
            return ptr::null_mut();
        };
        let mut request: Handle = 0;
        let mut outcome = 0u8;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                secret_store_handle as *const KeyExchangeSecretStoreHandle,
                account,
                sender.as_ptr(),
                recipient.as_ptr(),
                code.as_ref().map_or(ptr::null(), |code| code.as_ptr()),
                &mut request,
                &mut outcome,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let sent = hand_back_sent_request(env, &contact_send_longs(request, outcome));
        evidence.deliver(env, &wait_result_out);
        sent
    })
}

/// Accept the incoming contact request `requestHandle`, of any type, with a
/// request through a key exchange paid from `account`'s shielded notes, or by
/// adopting the one already sent (bridges
/// `platform_wallet_manager_accept_contact_request_v2_with_wait_result`). Blocks for the Halo 2
/// proof; returns the `EstablishedContact` handle (destroy with
/// `TokensNative.establishedContactDestroy`). 0 with an exception pending.
///
/// Calls `platform_wallet_manager_accept_contact_request_v2_with_wait_result`: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success (`wait_result.rs`). Renamed
/// from `acceptContactRequest` when the evidence slot was added, so a stale native library fails with
/// `UnsatisfiedLinkError` instead of receiving mismatched arguments.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_acceptContactRequestV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    secret_store_handle: jlong,
    account: jint,
    request_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };
        let Some(account) = jint_u32(env, account, "account") else {
            return 0;
        };
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return 0;
        };
        let mut established: Handle = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_accept_contact_request_v2_with_wait_result(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                secret_store_handle as *const KeyExchangeSecretStoreHandle,
                account,
                request_handle as Handle,
                &mut established,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        // Delivering the evidence cannot fail the accept: the handle is handed back either way.
        evidence.deliver(env, &wait_result_out);
        established as jlong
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
        KEY_EXCHANGE_READ_AGAIN, KEY_EXCHANGE_SECRET_STORE_LOCKED,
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

    /// The contact request exports, pinned on both sides: Rust by the type of each function, which
    /// the declarations below restate as Kotlin writes them.
    #[test]
    fn should_take_the_contact_request_exports_as_kotlin_has_to_declare_them() {
        let _: extern "system" fn(JNIEnv, JClass, jlong, JByteArray, JByteArray) -> jint =
            Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_contactRequestRoute;
        let _: extern "system" fn(JNIEnv, JClass, jlong, JByteArray) -> jboolean =
            Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_managedIdentityContactRequestPending;
        #[cfg(feature = "shielded")]
        {
            #[allow(clippy::type_complexity)]
            let _: extern "system" fn(
                JNIEnv,
                JClass,
                jlong,
                JByteArray,
                jlong,
                jlong,
                jint,
                JByteArray,
                JByteArray,
                jint,
                JString,
                JObjectArray,
            ) -> jlongArray =
                Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_sendContactRequestV2;
            #[allow(clippy::type_complexity)]
            let _: extern "system" fn(
                JNIEnv,
                JClass,
                jlong,
                JByteArray,
                jlong,
                jlong,
                jint,
                jlong,
                JObjectArray,
            ) -> jlong =
                Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_acceptContactRequestV2;
            let _: extern "system" fn(
                JNIEnv,
                JClass,
                jlong,
                JByteArray,
                JByteArray,
                JByteArray,
            ) -> jlongArray =
                Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_latestContactRequests;
        }

        let declarations: [(&str, &[&str], &str); 5] = [
            (
                "latestContactRequests",
                &["Long", "ByteArray", "ByteArray", "ByteArray"],
                "LongArray?",
            ),
            (
                "contactRequestRoute",
                &["Long", "ByteArray", "ByteArray?"],
                "Int",
            ),
            (
                "managedIdentityContactRequestPending",
                &["Long", "ByteArray"],
                "Boolean",
            ),
            (
                "sendContactRequestV2",
                &[
                    "Long",            // manager_handle
                    "ByteArray",       // wallet_id
                    "Long",            // resolver_handle
                    "Long",            // secret_store_handle
                    "Int",             // account
                    "ByteArray",       // sender_identity_id
                    "ByteArray",       // recipient_identity_id
                    "Int",             // intent
                    "String?",         // account_label
                    "Array<String?>?", // wait_result_out
                ],
                "LongArray?",
            ),
            (
                "acceptContactRequestV2",
                &[
                    "Long",            // manager_handle
                    "ByteArray",       // wallet_id
                    "Long",            // resolver_handle
                    "Long",            // secret_store_handle
                    "Int",             // account
                    "Long",            // request_handle
                    "Array<String?>?", // wait_result_out
                ],
                "Long",
            ),
        ];
        for (name, parameters, returns) in declarations {
            assert_eq!(
                kotlin_signature_in(KEY_EXCHANGES_NATIVE_KT, name),
                (
                    parameters.iter().map(ToString::to_string).collect(),
                    returns.to_string()
                ),
                "{name}"
            );
        }
    }

    /// The exports for contact codes, pinned as those above. The Kotlin declarations of the ones
    /// outside this module are held to them in `dashpay` and `tokens`.
    #[test]
    fn should_take_the_contact_code_exports_as_kotlin_has_to_declare_them() {
        let _: extern "system" fn(JNIEnv, JClass, jni::objects::JString) -> jint =
            crate::dashpay::Java_org_dashfoundation_dashsdk_ffi_DashpayNative_contactCodeKind;
        let _: extern "system" fn(JNIEnv, JClass, jlong) -> jboolean =
            crate::tokens::Java_org_dashfoundation_dashsdk_ffi_TokensNative_contactRequestHasContactCodeProof;
        let _: extern "system" fn(JNIEnv, JClass, jlong, JByteArray) -> jni::sys::jbyteArray =
            crate::tokens::Java_org_dashfoundation_dashsdk_ffi_TokensNative_contactRequestsFromCode;
        let _: extern "system" fn(
            JNIEnv,
            JClass,
            jlong,
            JByteArray,
            jni::objects::JString,
            jlong,
        ) -> jni::sys::jbyteArray =
            crate::dashpay::Java_org_dashfoundation_dashsdk_ffi_DashpayNative_showContactCode;
        #[cfg(feature = "shielded")]
        {
            #[allow(clippy::type_complexity)]
            let _: extern "system" fn(
                JNIEnv,
                JClass,
                jlong,
                JByteArray,
                jlong,
                jlong,
                jint,
                JByteArray,
                JByteArray,
                JString,
                JObjectArray,
            ) -> jlongArray =
                Java_org_dashfoundation_dashsdk_ffi_KeyExchangesNative_sendContactRequestFromCodeV2;
        }

        let declarations: [(&str, &[&str], &str); 1] = [(
            "sendContactRequestFromCodeV2",
            &[
                "Long",            // manager_handle
                "ByteArray",       // wallet_id
                "Long",            // resolver_handle
                "Long",            // secret_store_handle
                "Int",             // account
                "ByteArray",       // sender_identity_id
                "ByteArray",       // recipient_identity_id
                "String",          // code
                "Array<String?>?", // wait_result_out
            ],
            "LongArray?",
        )];
        for (name, parameters, returns) in declarations {
            assert_eq!(
                kotlin_signature_in(KEY_EXCHANGES_NATIVE_KT, name),
                (
                    parameters.iter().map(ToString::to_string).collect(),
                    returns.to_string()
                ),
                "{name}"
            );
        }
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
            disposition: KEY_EXCHANGE_READ_AGAIN,
        };
        assert_eq!(
            contact_sync_longs(1, &report),
            [1, 2, 3, 4, 5, i64::MAX, 7, 8, 9, 10, 1, 3]
        );
        assert_eq!(contact_sync_longs(0, &Default::default()), [0; 12]);
    }

    #[test]
    fn should_lay_out_the_latest_contact_requests_as_kotlin_reads_them() {
        let latest = LatestContactRequestsFFI {
            sent: 3,
            received: 2,
            rotation: 4,
        };
        assert_eq!(latest_contact_longs(&latest), [3, 2, 4]);
    }
}
