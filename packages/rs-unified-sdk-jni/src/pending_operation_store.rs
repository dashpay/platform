//! The host's storage of pending operations, bridged to a Kotlin
//! `NativePendingOperationStoreBridge` (Room on Android).
//!
//! Rust decides everything about a row. Each trampoline here copies one
//! call's arguments into JVM values, calls the bridge method of the same
//! name, and copies the answer back. Nothing here reads a row's body or
//! decides whether a key is held.
//!
//! One rule differs from the persistence bridge: a call that could not reach
//! Kotlin, a JNI error, a Kotlin exception and a panic all answer
//! [`PENDING_OPERATION_STORE_FAILED`]. The persistence bridge answers 1 for
//! those, and 1 here is "no row with this id", which Rust would take as a
//! fact about the store.

use crate::support::JVM;
#[cfg(feature = "test-hooks")]
use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
#[cfg(feature = "test-hooks")]
use jni::objects::JClass;
use jni::objects::{GlobalRef, JByteArray, JObject, JObjectArray, JString, JValue};
use jni::sys::jsize;
use jni::JNIEnv;
use platform_wallet_ffi::pending_operation_store::{
    PENDING_OPERATION_STORE_FAILED, PENDING_OPERATION_STORE_GATE_HELD,
    PENDING_OPERATION_STORE_INTENT_HELD, PENDING_OPERATION_STORE_NOT_FOUND,
    PENDING_OPERATION_STORE_OK,
};
#[cfg(feature = "test-hooks")]
use platform_wallet_ffi::platform_wallet_pending_operation_store_check;
use platform_wallet_ffi::{
    PendingOperationBytesFFI, PendingOperationRowFFI, PendingOperationSinkFn,
    PendingOperationStoreCallbacksFFI,
};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// `NativePendingOperationStoreBridge.onInsert`.
pub(crate) const INSERT_DESCRIPTOR: &str = "([B[BLjava/lang/String;ZJZJ[[B[B[B)I";
/// `NativePendingOperationStoreBridge.onPut`.
pub(crate) const PUT_DESCRIPTOR: &str = "([B[BLjava/lang/String;ZJZJ[[B[B)I";
/// `NativePendingOperationStoreBridge.onDelete`.
pub(crate) const DELETE_DESCRIPTOR: &str = "([B)I";
/// `NativePendingOperationStoreBridge.onGet`.
pub(crate) const GET_DESCRIPTOR: &str = "([B)[B";
/// `NativePendingOperationStoreBridge.onList`.
pub(crate) const LIST_DESCRIPTOR: &str = "([BZ)[[B";
/// `NativePendingOperationStoreBridge.onPurgeWallet`.
pub(crate) const PURGE_WALLET_DESCRIPTOR: &str = "([B)J";

/// Length of the array `onInsert` writes the holder into: the holder's
/// 16-byte id, then the held gate key's index as a big-endian `u32`.
const OUT_HOLDER_LEN: usize = 20;

/// The reason given when a call failed before Kotlin could say why.
const REASON_UNREACHABLE: &str = "the pending operation store could not be reached";
/// The reason given when a JNI call failed without a Kotlin exception.
const REASON_JNI: &str = "a JNI call of the pending operation store failed";
/// The callback itself panicked.
const REASON_PANIC: &str = "the pending operation store callback panicked";
/// The reason given when the arguments cannot be passed to Kotlin.
const REASON_ARGUMENT: &str = "a pending operation row cannot be passed to the store";
/// The reason given when Kotlin's answer is not one the call allows.
const REASON_ANSWER: &str = "the pending operation store gave an answer this call does not allow";

/// The context of the store's callbacks: the Kotlin bridge object.
pub(crate) struct KotlinPendingOperationStoreCtx {
    bridge: GlobalRef,
}

/// Why a trampoline answers [`PENDING_OPERATION_STORE_FAILED`].
enum Failure {
    /// A JNI call failed; a Kotlin exception may be pending.
    Jni,
    /// A fixed reason, with no exception involved.
    Reason(&'static str),
}

impl From<jni::errors::Error> for Failure {
    fn from(_: jni::errors::Error) -> Self {
        Failure::Jni
    }
}

/// The callbacks table for `bridge`, with a context Rust releases through
/// `release_fn`. `None` when the reference to `bridge` could not be taken;
/// nothing is allocated then.
pub(crate) fn store_callbacks(
    env: &mut JNIEnv,
    bridge: &JObject,
) -> Option<PendingOperationStoreCallbacksFFI> {
    let bridge = env.new_global_ref(bridge).ok()?;
    let context = Box::into_raw(Box::new(KotlinPendingOperationStoreCtx { bridge }));
    Some(PendingOperationStoreCallbacksFFI {
        struct_size: std::mem::size_of::<PendingOperationStoreCallbacksFFI>(),
        context: context as *mut c_void,
        insert_fn: Some(tramp_insert),
        put_fn: Some(tramp_put),
        delete_fn: Some(tramp_delete),
        get_fn: Some(tramp_get),
        list_fn: Some(tramp_list),
        purge_wallet_fn: Some(tramp_purge_wallet),
        release_fn: Some(tramp_release),
    })
}

/// Release a context [`store_callbacks`] made, for a table that was never
/// passed to the wallet.
///
/// # Safety
/// `callbacks.context` must come from [`store_callbacks`] and must not have
/// been passed to a wallet function, which would own it.
pub(crate) unsafe fn release_unused(callbacks: &PendingOperationStoreCallbacksFFI) {
    tramp_release(callbacks.context);
}

/// The answer of a call that allows only `allowed`: anything else is a
/// failure, never passed on as a code Rust would read as a fact.
fn allowed_answer(answer: i32, allowed: &[i32]) -> Result<i32, Failure> {
    if allowed.contains(&answer) {
        Ok(answer)
    } else {
        Err(Failure::Reason(REASON_ANSWER))
    }
}

/// A time in seconds as the `long` Kotlin stores, refusing what does not fit.
fn seconds(value: u64) -> Result<i64, Failure> {
    i64::try_from(value).map_err(|_| Failure::Reason(REASON_ARGUMENT))
}

/// Pass `reason` to the sink.
///
/// # Safety
/// `sink` and `emit` must be the pair Rust passed to the callback.
unsafe fn emit_reason(sink: *mut c_void, emit: PendingOperationSinkFn, reason: &str) {
    emit(sink, reason.as_ptr(), reason.len());
}

/// The class name of the pending Kotlin exception, clearing it. The message
/// is never read: it can carry SQL and file paths.
fn pending_exception_class(env: &mut JNIEnv) -> Option<String> {
    let thrown = env.exception_occurred().ok()?;
    // JNI allows no other call while an exception is pending.
    env.exception_clear().ok()?;
    if thrown.is_null() {
        return None;
    }
    let class = env.get_object_class(&thrown).ok()?;
    let name = env
        .call_method(&class, "getName", "()Ljava/lang/String;", &[])
        .and_then(|value| value.l());
    let name = match name {
        Ok(name) => JString::from(name),
        Err(_) => {
            let _ = env.exception_clear();
            return None;
        }
    };
    let text: Option<String> = env.get_string(&name).ok().map(Into::into);
    text
}

/// Attach the current thread and call `f` with the env and the bridge
/// object. Every failure answers [`PENDING_OPERATION_STORE_FAILED`] with a
/// reason passed to the sink.
///
/// # Safety
/// `context` must be a live [`KotlinPendingOperationStoreCtx`] pointer, and
/// `sink` / `emit` the pair Rust passed to the callback.
unsafe fn with_store<F>(
    context: *mut c_void,
    sink: *mut c_void,
    emit: PendingOperationSinkFn,
    f: F,
) -> i32
where
    F: FnOnce(&mut JNIEnv, &JObject) -> Result<i32, Failure>,
{
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let Some(vm) = JVM.get() else {
            emit_reason(sink, emit, REASON_UNREACHABLE);
            return PENDING_OPERATION_STORE_FAILED;
        };
        let Ok(mut env) = vm.attach_current_thread_as_daemon() else {
            emit_reason(sink, emit, REASON_UNREACHABLE);
            return PENDING_OPERATION_STORE_FAILED;
        };
        if context.is_null() {
            emit_reason(sink, emit, REASON_UNREACHABLE);
            return PENDING_OPERATION_STORE_FAILED;
        }
        let ctx = &*(context as *const KotlinPendingOperationStoreCtx);
        let bridge = ctx.bridge.as_obj();
        let env: &mut JNIEnv = &mut env;
        let framed = env.with_local_frame(64, |env| -> Result<i32, jni::errors::Error> {
            match f(env, bridge) {
                Ok(answer) => Ok(answer),
                Err(Failure::Reason(reason)) => {
                    let _ = env.exception_clear();
                    emit_reason(sink, emit, reason);
                    Ok(PENDING_OPERATION_STORE_FAILED)
                }
                Err(Failure::Jni) => {
                    let class = pending_exception_class(env);
                    // Reading the class name can itself throw: nothing may
                    // stay pending on a worker thread that is used again.
                    let _ = env.exception_clear();
                    match class {
                        Some(class) => emit_reason(sink, emit, &class),
                        None => emit_reason(sink, emit, REASON_JNI),
                    }
                    Ok(PENDING_OPERATION_STORE_FAILED)
                }
            }
        });
        match framed {
            Ok(answer) => answer,
            Err(_) => {
                let _ = env.exception_clear();
                emit_reason(sink, emit, REASON_JNI);
                PENDING_OPERATION_STORE_FAILED
            }
        }
    }));
    outcome.unwrap_or_else(|_| {
        // The panic's payload is not passed on: it can carry application data.
        emit_reason(sink, emit, REASON_PANIC);
        PENDING_OPERATION_STORE_FAILED
    })
}

/// Copy `len` bytes at `ptr` into a JVM `byte[]`; empty for a null pointer.
///
/// # Safety
/// `ptr` must be readable for `len` bytes, or null.
unsafe fn byte_array<'l>(
    env: &JNIEnv<'l>,
    ptr: *const u8,
    len: usize,
) -> Result<JByteArray<'l>, jni::errors::Error> {
    if ptr.is_null() || len == 0 {
        return env.new_byte_array(0);
    }
    env.byte_array_from_slice(std::slice::from_raw_parts(ptr, len))
}

/// The JVM values of a row's fields, in the order `onInsert` and `onPut`
/// take them.
struct RowValues<'l> {
    id: JByteArray<'l>,
    wallet_id: JByteArray<'l>,
    intent_key: JString<'l>,
    is_open: bool,
    created_at: i64,
    has_closed_at: bool,
    closed_at: i64,
    gate_keys: JObjectArray<'l>,
    body: JByteArray<'l>,
}

/// Copy `row` into JVM values.
///
/// # Safety
/// `row` must point to a row valid for the call, as Rust passes it.
unsafe fn row_values<'l>(
    env: &mut JNIEnv<'l>,
    row: *const PendingOperationRowFFI,
) -> Result<RowValues<'l>, Failure> {
    if row.is_null() {
        return Err(Failure::Reason(REASON_ARGUMENT));
    }
    let row = &*row;
    let intent = if row.intent_key.is_null() || row.intent_key_len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(row.intent_key, row.intent_key_len)
    };
    let intent = std::str::from_utf8(intent).map_err(|_| Failure::Reason(REASON_ARGUMENT))?;
    let created_at = seconds(row.created_at)?;
    let closed_at = seconds(row.closed_at)?;
    let gate_count =
        jsize::try_from(row.gate_keys_count).map_err(|_| Failure::Reason(REASON_ARGUMENT))?;
    let gate_keys = env.new_object_array(gate_count, "[B", JObject::null())?;
    for index in 0..row.gate_keys_count {
        let key: PendingOperationBytesFFI = *row.gate_keys.add(index);
        let bytes = byte_array(env, key.ptr, key.len)?;
        env.set_object_array_element(&gate_keys, index as jsize, &bytes)?;
        env.delete_local_ref(bytes)?;
    }
    Ok(RowValues {
        id: env.byte_array_from_slice(&row.id)?,
        wallet_id: env.byte_array_from_slice(&row.wallet_id)?,
        intent_key: env.new_string(intent)?,
        is_open: row.is_open,
        created_at,
        has_closed_at: row.has_closed_at,
        closed_at,
        gate_keys,
        body: byte_array(env, row.body, row.body_len)?,
    })
}

unsafe extern "C" fn tramp_insert(
    context: *mut c_void,
    row: *const PendingOperationRowFFI,
    out_holder_id: *mut u8,
    out_gate_index: *mut usize,
    sink: *mut c_void,
    emit: PendingOperationSinkFn,
) -> i32 {
    with_store(context, sink, emit, |env, bridge| {
        let values = row_values(env, row)?;
        let out_holder = env.new_byte_array(OUT_HOLDER_LEN as jsize)?;
        let answer = env
            .call_method(
                bridge,
                "onInsert",
                INSERT_DESCRIPTOR,
                &[
                    JValue::Object(&values.id),
                    JValue::Object(&values.wallet_id),
                    JValue::Object(&values.intent_key),
                    JValue::Bool(values.is_open as u8),
                    JValue::Long(values.created_at),
                    JValue::Bool(values.has_closed_at as u8),
                    JValue::Long(values.closed_at),
                    JValue::Object(&values.gate_keys),
                    JValue::Object(&values.body),
                    JValue::Object(&out_holder),
                ],
            )?
            .i()?;
        let answer = allowed_answer(
            answer,
            &[
                PENDING_OPERATION_STORE_OK,
                PENDING_OPERATION_STORE_INTENT_HELD,
                PENDING_OPERATION_STORE_GATE_HELD,
            ],
        )?;
        if answer != PENDING_OPERATION_STORE_OK {
            let holder = env.convert_byte_array(&out_holder)?;
            let (id, index) = holder_and_index(&holder).ok_or(Failure::Reason(REASON_ANSWER))?;
            if !out_holder_id.is_null() {
                std::ptr::copy_nonoverlapping(id.as_ptr(), out_holder_id, id.len());
            }
            if answer == PENDING_OPERATION_STORE_GATE_HELD && !out_gate_index.is_null() {
                *out_gate_index = index;
            }
        }
        Ok(answer)
    })
}

/// The holder's id and the held gate key's index, from what `onInsert`
/// wrote. `None` when the array is not the length it was given.
fn holder_and_index(holder: &[u8]) -> Option<([u8; 16], usize)> {
    if holder.len() != OUT_HOLDER_LEN {
        return None;
    }
    let id: [u8; 16] = holder[..16].try_into().ok()?;
    let index = u32::from_be_bytes(holder[16..].try_into().ok()?);
    Some((id, usize::try_from(index).ok()?))
}

unsafe extern "C" fn tramp_put(
    context: *mut c_void,
    row: *const PendingOperationRowFFI,
    sink: *mut c_void,
    emit: PendingOperationSinkFn,
) -> i32 {
    with_store(context, sink, emit, |env, bridge| {
        let values = row_values(env, row)?;
        let answer = env
            .call_method(
                bridge,
                "onPut",
                PUT_DESCRIPTOR,
                &[
                    JValue::Object(&values.id),
                    JValue::Object(&values.wallet_id),
                    JValue::Object(&values.intent_key),
                    JValue::Bool(values.is_open as u8),
                    JValue::Long(values.created_at),
                    JValue::Bool(values.has_closed_at as u8),
                    JValue::Long(values.closed_at),
                    JValue::Object(&values.gate_keys),
                    JValue::Object(&values.body),
                ],
            )?
            .i()?;
        allowed_answer(
            answer,
            &[
                PENDING_OPERATION_STORE_OK,
                PENDING_OPERATION_STORE_NOT_FOUND,
            ],
        )
    })
}

unsafe extern "C" fn tramp_delete(
    context: *mut c_void,
    id: *const u8,
    sink: *mut c_void,
    emit: PendingOperationSinkFn,
) -> i32 {
    with_store(context, sink, emit, |env, bridge| {
        if id.is_null() {
            return Err(Failure::Reason(REASON_ARGUMENT));
        }
        let id = byte_array(env, id, 16)?;
        let answer = env
            .call_method(
                bridge,
                "onDelete",
                DELETE_DESCRIPTOR,
                &[JValue::Object(&id)],
            )?
            .i()?;
        allowed_answer(
            answer,
            &[
                PENDING_OPERATION_STORE_OK,
                PENDING_OPERATION_STORE_NOT_FOUND,
            ],
        )
    })
}

unsafe extern "C" fn tramp_get(
    context: *mut c_void,
    id: *const u8,
    sink: *mut c_void,
    emit: PendingOperationSinkFn,
) -> i32 {
    with_store(context, sink, emit, |env, bridge| {
        if id.is_null() {
            return Err(Failure::Reason(REASON_ARGUMENT));
        }
        let id = byte_array(env, id, 16)?;
        let body = env
            .call_method(bridge, "onGet", GET_DESCRIPTOR, &[JValue::Object(&id)])?
            .l()?;
        if body.is_null() {
            return Ok(PENDING_OPERATION_STORE_NOT_FOUND);
        }
        let body = env.convert_byte_array(JByteArray::from(body))?;
        emit(sink, body.as_ptr(), body.len());
        Ok(PENDING_OPERATION_STORE_OK)
    })
}

unsafe extern "C" fn tramp_list(
    context: *mut c_void,
    wallet_id: *const u8,
    open_only: bool,
    sink: *mut c_void,
    emit: PendingOperationSinkFn,
) -> i32 {
    with_store(context, sink, emit, |env, bridge| {
        let wallet: JObject = if wallet_id.is_null() {
            JObject::null()
        } else {
            byte_array(env, wallet_id, 32)?.into()
        };
        let bodies = env
            .call_method(
                bridge,
                "onList",
                LIST_DESCRIPTOR,
                &[JValue::Object(&wallet), JValue::Bool(open_only as u8)],
            )?
            .l()?;
        if bodies.is_null() {
            return Err(Failure::Reason(REASON_ANSWER));
        }
        let bodies = JObjectArray::from(bodies);
        let count = env.get_array_length(&bodies)?;
        // Read every body before passing any to the sink: a failure part
        // way would otherwise leave bodies in what Rust reads as the reason.
        let mut read = Vec::with_capacity(count.max(0) as usize);
        for index in 0..count {
            let body = env.get_object_array_element(&bodies, index)?;
            if body.is_null() {
                return Err(Failure::Reason(REASON_ANSWER));
            }
            let body = JByteArray::from(body);
            read.push(env.convert_byte_array(&body)?);
            env.delete_local_ref(body)?;
        }
        for body in &read {
            emit(sink, body.as_ptr(), body.len());
        }
        Ok(PENDING_OPERATION_STORE_OK)
    })
}

unsafe extern "C" fn tramp_purge_wallet(
    context: *mut c_void,
    wallet_id: *const u8,
    out_count: *mut u64,
    sink: *mut c_void,
    emit: PendingOperationSinkFn,
) -> i32 {
    with_store(context, sink, emit, |env, bridge| {
        if wallet_id.is_null() {
            return Err(Failure::Reason(REASON_ARGUMENT));
        }
        let wallet = byte_array(env, wallet_id, 32)?;
        let count = env
            .call_method(
                bridge,
                "onPurgeWallet",
                PURGE_WALLET_DESCRIPTOR,
                &[JValue::Object(&wallet)],
            )?
            .j()?;
        let count = u64::try_from(count).map_err(|_| Failure::Reason(REASON_ANSWER))?;
        if !out_count.is_null() {
            *out_count = count;
        }
        Ok(PENDING_OPERATION_STORE_OK)
    })
}

/// Drop the reference to the Kotlin bridge. Never calls Kotlin.
unsafe extern "C" fn tramp_release(context: *mut c_void) {
    if context.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(Box::from_raw(
            context as *mut KotlinPendingOperationStoreCtx,
        ));
    }));
}

/// `PendingOperationStoreCheckNative.check`: run the wallet's own check of a
/// host store against `bridge`. For the SDK's instrumented tests, against
/// the store it ships; compiled only with the `test-hooks` feature.
#[cfg(feature = "test-hooks")]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PendingOperationStoreCheckNative_check(
    mut env: JNIEnv,
    _class: JClass,
    bridge: JObject,
) {
    guard(&mut env, (), |env| {
        let Some(callbacks) = store_callbacks(env, &bridge) else {
            throw_sdk_exception(env, 99, "NewGlobalRef(pending operation store) failed");
            return;
        };
        // SAFETY: the table is complete and its context stays valid until
        // the check calls `release_fn`, which it does before it returns.
        let result = unsafe { platform_wallet_pending_operation_store_check(&callbacks) };
        take_pwffi_error(env, result);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_answer_failed_for_an_answer_the_call_does_not_allow() {
        let by_id = [
            PENDING_OPERATION_STORE_OK,
            PENDING_OPERATION_STORE_NOT_FOUND,
        ];
        assert!(matches!(allowed_answer(0, &by_id), Ok(0)));
        assert!(matches!(allowed_answer(1, &by_id), Ok(1)));
        for answer in [2, 3, -1, 7, i32::MIN] {
            assert!(matches!(
                allowed_answer(answer, &by_id),
                Err(Failure::Reason(REASON_ANSWER))
            ));
        }
        // "No row with this id" is not an answer an insert may give.
        let insert = [
            PENDING_OPERATION_STORE_OK,
            PENDING_OPERATION_STORE_INTENT_HELD,
            PENDING_OPERATION_STORE_GATE_HELD,
        ];
        assert!(matches!(
            allowed_answer(PENDING_OPERATION_STORE_NOT_FOUND, &insert),
            Err(Failure::Reason(REASON_ANSWER))
        ));
    }

    #[test]
    fn should_refuse_a_time_kotlin_cannot_hold() {
        assert!(matches!(seconds(0), Ok(0)));
        assert!(matches!(seconds(i64::MAX as u64), Ok(i64::MAX)));
        assert!(matches!(
            seconds(i64::MAX as u64 + 1),
            Err(Failure::Reason(REASON_ARGUMENT))
        ));
        assert!(matches!(
            seconds(u64::MAX),
            Err(Failure::Reason(REASON_ARGUMENT))
        ));
    }

    #[test]
    fn should_read_the_holder_and_the_gate_index_kotlin_wrote() {
        let mut holder = [0u8; OUT_HOLDER_LEN];
        holder[..16].copy_from_slice(&[0xAB; 16]);
        holder[16..].copy_from_slice(&[0, 0, 1, 2]);
        assert_eq!(holder_and_index(&holder), Some(([0xAB; 16], 258)));
        assert_eq!(holder_and_index(&holder[..19]), None);
        assert_eq!(holder_and_index(&[0u8; 21]), None);
    }

    #[test]
    fn should_answer_failed_and_never_not_found_when_kotlin_cannot_be_reached() {
        unsafe extern "C" fn collect(sink: *mut c_void, bytes: *const u8, len: usize) {
            let reason = &mut *(sink as *mut Vec<u8>);
            reason.extend_from_slice(std::slice::from_raw_parts(bytes, len));
        }
        // No JVM is loaded in a Rust test, so every callback takes the
        // "cannot be reached" path.
        let mut reason = Vec::<u8>::new();
        let sink = &mut reason as *mut Vec<u8> as *mut c_void;
        let id = [0u8; 16];
        let wallet = [0u8; 32];
        let mut count = 7u64;
        let answers = unsafe {
            [
                tramp_delete(std::ptr::null_mut(), id.as_ptr(), sink, collect),
                tramp_get(std::ptr::null_mut(), id.as_ptr(), sink, collect),
                tramp_list(std::ptr::null_mut(), wallet.as_ptr(), true, sink, collect),
                tramp_purge_wallet(
                    std::ptr::null_mut(),
                    wallet.as_ptr(),
                    &mut count,
                    sink,
                    collect,
                ),
                tramp_put(std::ptr::null_mut(), std::ptr::null(), sink, collect),
                tramp_insert(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    sink,
                    collect,
                ),
            ]
        };
        assert_eq!(answers, [PENDING_OPERATION_STORE_FAILED; 6]);
        assert_eq!(count, 7);
        assert_eq!(
            String::from_utf8(reason).unwrap(),
            REASON_UNREACHABLE.repeat(6)
        );
    }

    #[test]
    fn should_pin_the_descriptors_of_the_kotlin_bridge() {
        assert_eq!(INSERT_DESCRIPTOR, "([B[BLjava/lang/String;ZJZJ[[B[B[B)I");
        assert_eq!(PUT_DESCRIPTOR, "([B[BLjava/lang/String;ZJZJ[[B[B)I");
        assert_eq!(DELETE_DESCRIPTOR, "([B)I");
        assert_eq!(GET_DESCRIPTOR, "([B)[B");
        assert_eq!(LIST_DESCRIPTOR, "([BZ)[[B");
        assert_eq!(PURGE_WALLET_DESCRIPTOR, "([B)J");
    }
}
