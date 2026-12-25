//! JNI bridge for the mnemonic resolver — the synchronous
//! "fetch mnemonic (and BIP-39 passphrase) for wallet_id" vtable Rust
//! invokes whenever a derivation needs the seed
//! (`rs-sdk-ffi/src/mnemonic_resolver.rs`).
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.MnemonicNative` +
//! the `NativeMnemonicBridge` implementation (`MnemonicResolverAndPersister`),
//! which decrypts the Keystore-wrapped mnemonic on demand.

use crate::support::{guard, take_pwffi_error, JVM};
use jni::objects::{GlobalRef, JClass, JObject};
use jni::sys::{jint, jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use platform_wallet_ffi::mnemonic_words::{
    platform_wallet_mnemonic_free, platform_wallet_mnemonic_generate,
};
use rs_sdk_ffi::{
    dash_sdk_mnemonic_resolver_create_with_passphrase, dash_sdk_mnemonic_resolver_destroy,
    MnemonicResolverHandle,
};
use std::ffi::{c_void, CStr};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

/// Result codes from `rs-sdk-ffi::mnemonic_resolver_result`.
const RESULT_OK: i32 = 0;
const RESULT_NOT_FOUND: i32 = 1;
const RESULT_BUFFER_TOO_SMALL: i32 = 2;
const RESULT_OTHER: i32 = 3;

/// Sentinel returns from `NativeMnemonicBridge.resolveMnemonicInto` and
/// `resolvePassphraseInto`
/// (keep in sync with the Kotlin companion constants).
const RESOLVE_NOT_FOUND: i32 = -1;
const RESOLVE_BUFFER_TOO_SMALL: i32 = -2;
const RESOLVE_OTHER: i32 = -3;

struct KotlinMnemonicCtx {
    bridge: GlobalRef,
}

/// The synchronous resolve trampoline. May fire on Tokio worker threads —
/// attaches as daemon and calls
/// `NativeMnemonicBridge.resolveMnemonicInto(byte[], byte[]): int` — the
/// out-buffer contract: Kotlin writes raw UTF-8 phrase bytes into a Java
/// buffer sized to the Rust caller's capacity, this trampoline copies
/// them straight into the Rust-owned buffer and then ZEROES the Java
/// buffer. No `java.lang.String` of the phrase ever exists (an immutable
/// String can't be scrubbed and would sit in the JVM heap, recoverable
/// from a heap dump, until — if ever — collected). Never unwinds.
unsafe extern "C" fn resolve_trampoline(
    ctx: *const c_void,
    wallet_id_bytes: *const u8,
    out_mnemonic_utf8: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    resolve_secret_into(
        ctx,
        wallet_id_bytes,
        out_mnemonic_utf8,
        out_capacity,
        out_len,
        Secret::Mnemonic,
    )
}

/// The passphrase-resolve trampoline (`MnemonicPassphraseResolveCallback`):
/// calls `NativeMnemonicBridge.resolvePassphraseInto(byte[], byte[]): int`
/// with the same out-buffer discipline as [`resolve_trampoline`]. A length of
/// 0 is the bridge's "this wallet has no passphrase"; every negative return
/// is a failed read, which Rust refuses to derive past. Which passphrases are
/// valid is Rust's to check (`resolve_mnemonic_and_passphrase`). Never unwinds.
unsafe extern "C" fn resolve_passphrase_trampoline(
    ctx: *const c_void,
    wallet_id_bytes: *const u8,
    out_passphrase_utf8: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    resolve_secret_into(
        ctx,
        wallet_id_bytes,
        out_passphrase_utf8,
        out_capacity,
        out_len,
        Secret::Passphrase,
    )
}

/// Which secret a trampoline asks the Kotlin bridge for.
#[derive(Clone, Copy)]
enum Secret {
    /// `resolveMnemonicInto`; Rust's buffer gets a NUL after the phrase.
    Mnemonic,
    /// `resolvePassphraseInto`; Rust reads `out_len` bytes and no NUL.
    Passphrase,
}

/// The body of both trampolines: ask the bridge to write the secret of the
/// wallet into a Java buffer, copy it into Rust's buffer, then zero the Java
/// buffer.
unsafe fn resolve_secret_into(
    ctx: *const c_void,
    wallet_id_bytes: *const u8,
    out_utf8: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
    secret: Secret,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if ctx.is_null() || wallet_id_bytes.is_null() || out_utf8.is_null() || out_len.is_null() {
            return RESULT_OTHER;
        }
        let ctx = &*(ctx as *const KotlinMnemonicCtx);
        let Some(vm) = JVM.get() else {
            return RESULT_OTHER;
        };
        let Ok(mut env) = vm.attach_current_thread_as_daemon() else {
            return RESULT_OTHER;
        };

        let (method, usable) = match secret {
            // A zero-capacity out buffer cannot even hold the NUL terminator;
            // reject up front (the `usable = cap - 1` arithmetic below would
            // otherwise let an empty phrase write one byte out of bounds).
            Secret::Mnemonic if out_capacity == 0 => return RESULT_BUFFER_TOO_SMALL,
            // Reserve one byte of the Rust capacity for the NUL terminator.
            Secret::Mnemonic => ("resolveMnemonicInto", out_capacity - 1),
            Secret::Passphrase => ("resolvePassphraseInto", out_capacity),
        };
        let Ok(usable_jint) = i32::try_from(usable) else {
            return RESULT_OTHER;
        };

        let code = match env.with_local_frame(16, |env| -> Result<i32, jni::errors::Error> {
            let wallet_id = std::slice::from_raw_parts(wallet_id_bytes, 32);
            let jwallet_id = env.byte_array_from_slice(wallet_id)?;
            let jout = env.new_byte_array(usable_jint)?;
            let written = env
                .call_method(
                    ctx.bridge.as_obj(),
                    method,
                    "([B[B)I",
                    &[(&jwallet_id).into(), (&jout).into()],
                )?
                .i()?;

            let code = match written {
                RESOLVE_NOT_FOUND => RESULT_NOT_FOUND,
                RESOLVE_BUFFER_TOO_SMALL => RESULT_BUFFER_TOO_SMALL,
                RESOLVE_OTHER => RESULT_OTHER,
                len if len < 0 || len as usize > usable => RESULT_OTHER,
                len => {
                    let len = len as usize;
                    // Copy the secret bytes straight from the Java buffer
                    // into the Rust-owned out buffer, then scrub the Java
                    // buffer — the only JVM-side plaintext copy.
                    // `.cast()`: c_char is i8 on x86_64 but u8 on
                    // aarch64-linux-android; jbyte is always i8.
                    let dst = std::slice::from_raw_parts_mut(out_utf8.cast::<i8>(), len);
                    env.get_byte_array_region(&jout, 0, dst)?;
                    if let Secret::Mnemonic = secret {
                        *(out_utf8.add(len)) = 0;
                    }
                    *out_len = len;
                    RESULT_OK
                }
            };
            let zeros = vec![0i8; usable];
            env.set_byte_array_region(&jout, 0, &zeros)?;
            Ok(code)
        }) {
            Ok(code) => code,
            Err(_) => {
                let _ = env.exception_clear();
                RESULT_OTHER
            }
        };
        // The bridge may keep the passphrase it read with the phrase for the
        // passphrase callback that follows. When this call failed, that
        // callback either never comes (a failed phrase) or never reached the
        // bridge (a failed passphrase), so tell the bridge to wipe it now.
        if code != RESULT_OK {
            discard_pending_passphrase(&mut env, ctx);
        }
        code
    }));
    result.unwrap_or(RESULT_OTHER)
}

/// Calls `NativeMnemonicBridge.discardPendingPassphrase()`, best-effort: a
/// failure here leaves the copy to the next phrase callback on this thread or
/// to the resolver's `close()`, which wipe it too.
fn discard_pending_passphrase(env: &mut JNIEnv, ctx: &KotlinMnemonicCtx) {
    if env
        .call_method(ctx.bridge.as_obj(), "discardPendingPassphrase", "()V", &[])
        .is_err()
    {
        let _ = env.exception_clear();
    }
}

unsafe extern "C" fn destroy_trampoline(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    // Dropping the GlobalRef needs a JNIEnv; attach if necessary.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let ctx = Box::from_raw(ctx as *mut KotlinMnemonicCtx);
        if let Some(vm) = JVM.get() {
            // GlobalRef's Drop attaches internally via its cached JavaVM;
            // ensure the thread is attached so the delete succeeds.
            let _ = vm.attach_current_thread_as_daemon();
        }
        drop(ctx);
    }));
}

/// Create a mnemonic resolver handle backed by a Kotlin
/// `NativeMnemonicBridge`, with its passphrase callback: every derivation
/// reads the wallet's phrase and then its BIP-39 passphrase, which the
/// bridge reports as absent (length 0) only for a wallet that has none.
/// Returns the `MnemonicResolverHandle` pointer
/// as jlong; release with [`Java_org_dashfoundation_dashsdk_ffi_MnemonicNative_destroyResolver`].
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_MnemonicNative_createResolver(
    mut env: JNIEnv,
    _class: JClass,
    bridge: JObject,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Ok(global) = env.new_global_ref(&bridge) else {
            return 0;
        };
        let ctx = Box::into_raw(Box::new(KotlinMnemonicCtx { bridge: global }));
        let handle = unsafe {
            dash_sdk_mnemonic_resolver_create_with_passphrase(
                ctx as *mut c_void,
                resolve_trampoline,
                resolve_passphrase_trampoline,
                destroy_trampoline,
            )
        };
        handle as jlong
    })
}

/// Destroy a resolver from `createResolver`. Safe on 0. Runs the destroy
/// callback (dropping the Kotlin bridge GlobalRef) exactly once.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_MnemonicNative_destroyResolver(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    guard(&mut env, (), |_| unsafe {
        dash_sdk_mnemonic_resolver_destroy(handle as *mut MnemonicResolverHandle)
    });
}

/// Generate a fresh BIP-39 mnemonic via platform-wallet-ffi — the same
/// `platform_wallet_mnemonic_generate` call `Mnemonic.generate()` uses in
/// `SwiftDashSDK/KeyWallet/Mnemonic.swift`. `wordCount` ∈ {12,15,18,21,24};
/// `language` is the `FFIMnemonicLanguage` ordinal (0 = English). Throws on
/// failure, including for an unknown ordinal.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_MnemonicNative_generateMnemonic(
    mut env: JNIEnv,
    _class: JClass,
    word_count: jint,
    language: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut phrase_ptr: *mut c_char = ptr::null_mut();
        // A negative ordinal wraps to a value Rust refuses as unknown.
        let result = unsafe {
            platform_wallet_mnemonic_generate(
                word_count.max(0) as u32,
                language as u32,
                &mut phrase_ptr,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if phrase_ptr.is_null() {
            take_pwffi_error(
                env,
                PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorNullPointer,
                    "platform_wallet_mnemonic_generate returned a NULL phrase pointer",
                ),
            );
            return ptr::null_mut();
        }
        let mut phrase = unsafe { CStr::from_ptr(phrase_ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_mnemonic_free(phrase_ptr) };
        let jstr = env
            .new_string(&phrase)
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut());
        // Zero the intermediate copy of the phrase.
        unsafe { phrase.as_bytes_mut().iter_mut().for_each(|b| *b = 0) };
        jstr
    })
}
