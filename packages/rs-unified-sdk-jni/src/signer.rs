//! JNI bridge for the async signer vtable
//! (`rs-sdk-ffi/src/signer.rs::SignerVTable`).
//!
//! Flow (mirrors `KeychainSigner.swift`):
//! 1. Rust needs a signature → `sign_async` trampoline fires (Tokio thread).
//! 2. The trampoline parks `{completion_ctx, completion}` behind a token
//!    and calls `NativeSignerBridge.signAsync(pubkey, keyType, data, token)`,
//!    which returns immediately.
//! 3. Kotlin decrypts the private key (BiometricPrompt hop if the Keystore
//!    auth window expired), signs via the one-shot
//!    `dash_sdk_sign_with_identity_private_key` helper, which checks the
//!    private key belongs to the key and signs in the scheme of its type
//!    (exactly like Swift; no crypto in the language layer), zeroes the
//!    buffer, then calls `completeSign(token, signature, errorCode, error)`.
//!    Which key types it signs is Rust's answer too
//!    (`dash_sdk_identity_private_key_signs_key_type`).
//! 4. `completeSign` reclaims the token and fires the Rust completion
//!    exactly once.
//!
//! `can_sign_with` stays synchronous: a fast Kotlin lookup.

use crate::results::{unwrap_handle, unwrap_signature};
use crate::support::{
    guard, net_from_ord, read_jcstring, read_jstring, throw_sdk_exception, JCStringError, JVM,
};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong};
use jni::JNIEnv;
use platform_wallet_ffi::{dash_sdk_identity_private_key_match, IdentityPrivateKeyMatchFFI};
use rs_sdk_ffi::{
    dash_sdk_identity_private_key_signs_key_type, dash_sdk_sign_with_identity_private_key,
    dash_sdk_sign_with_mnemonic_and_path, dash_sdk_signer_create_from_private_key,
    dash_sdk_signer_create_with_ctx, dash_sdk_signer_destroy, dash_sdk_signer_sign,
    DashSDKErrorCode, SignCompletionCallback, SignerHandle, SIGN_WITH_MNEMONIC_OK,
};
use std::ffi::{c_void, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use zeroize::Zeroizing;

struct KotlinSignerCtx {
    bridge: GlobalRef,
}

/// Parked completion for one in-flight sign request. Reclaimed exactly
/// once by `completeSign`; `sign_async` contract violations (double
/// completion) are prevented on the Kotlin side by the single-shot token.
struct PendingSign {
    completion_ctx: *mut c_void,
    completion: SignCompletionCallback,
}

// SAFETY: the raw completion pointers are only touched by the thread that
// reclaims the Box in completeSign, exactly once.
unsafe impl Send for PendingSign {}

/// Fire a parked completion with an error code + message. Consumes the
/// pending completion (callers deref the reconstituted box exactly once).
/// [`error_code`] is a `DashSDKSignerErrorCode` discriminant — internal JNI
/// failure paths pass 0 (`Generic`); Kotlin supplies the typed code
/// (dashpay/platform#4060 finding 7).
unsafe fn complete_with_error(pending: PendingSign, error_code: i32, message: &str) {
    let c_message = CString::new(message)
        .unwrap_or_else(|_| CString::new("signing failed").expect("static string"));
    (pending.completion)(
        pending.completion_ctx,
        ptr::null(),
        0,
        error_code,
        c_message.as_ptr(),
    );
}

unsafe extern "C" fn sign_async_trampoline(
    signer: *const c_void,
    pubkey_bytes: *const u8,
    pubkey_len: usize,
    key_type: u8,
    data: *const u8,
    data_len: usize,
    completion_ctx: *mut c_void,
    completion: SignCompletionCallback,
) {
    let pending = Box::new(PendingSign {
        completion_ctx,
        completion,
    });
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if signer.is_null() {
            return Err(pending);
        }
        let ctx = &*(signer as *const KotlinSignerCtx);
        let Some(vm) = JVM.get() else {
            return Err(pending);
        };
        let Ok(mut env) = vm.attach_current_thread_as_daemon() else {
            return Err(pending);
        };

        // Copy the borrowed buffers before returning (callback-window rule).
        let pubkey = std::slice::from_raw_parts(pubkey_bytes, pubkey_len);
        let payload = std::slice::from_raw_parts(data, data_len);
        if env.push_local_frame(16).is_err() {
            let _ = env.exception_clear();
            return Err(pending);
        }
        let (Ok(jpubkey), Ok(jdata)) = (
            env.byte_array_from_slice(pubkey),
            env.byte_array_from_slice(payload),
        ) else {
            let _ = env.exception_clear();
            let _ = env.pop_local_frame(&JObject::null());
            return Err(pending);
        };

        let token = Box::into_raw(pending) as jlong;
        let dispatched = env.call_method(
            ctx.bridge.as_obj(),
            "signAsync",
            "([BI[BJ)V",
            &[
                (&jpubkey).into(),
                (key_type as jint).into(),
                (&jdata).into(),
                token.into(),
            ],
        );
        if dispatched.is_err() {
            let _ = env.exception_clear();
            let _ = env.pop_local_frame(&JObject::null());
            // Reclaim the token we just leaked and fail the request.
            return Err(Box::from_raw(token as *mut PendingSign));
        }
        let _ = env.pop_local_frame(&JObject::null());
        Ok(())
    }));

    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(pending)) => complete_with_error(*pending, 0, "JNI signer dispatch failed"),
        // The pending box was moved into the closure; on panic before the
        // token leak it was dropped — nothing left to complete. Rust's
        // 5-minute completion timeout bounds the damage of this edge.
        Err(_) => {}
    }
}

unsafe extern "C" fn can_sign_trampoline(
    signer: *const c_void,
    pubkey_bytes: *const u8,
    pubkey_len: usize,
    key_type: u8,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if signer.is_null() {
            return false;
        }
        let ctx = &*(signer as *const KotlinSignerCtx);
        let Some(vm) = JVM.get() else { return false };
        let Ok(mut env) = vm.attach_current_thread_as_daemon() else {
            return false;
        };
        let pubkey = std::slice::from_raw_parts(pubkey_bytes, pubkey_len);
        match env.with_local_frame(16, |env| {
            let jpubkey = env.byte_array_from_slice(pubkey)?;
            env.call_method(
                ctx.bridge.as_obj(),
                "canSignWith",
                "([BI)Z",
                &[(&jpubkey).into(), (key_type as jint).into()],
            )?
            .z()
        }) {
            Ok(can_sign) => can_sign,
            Err(_) => {
                let _ = env.exception_clear();
                false
            }
        }
    }))
    .unwrap_or(false)
}

unsafe extern "C" fn destroy_trampoline(signer: *mut c_void) {
    if signer.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(vm) = JVM.get() {
            let _ = vm.attach_current_thread_as_daemon();
        }
        drop(Box::from_raw(signer as *mut KotlinSignerCtx));
    }));
}

/// Create a `SignerHandle` backed by a Kotlin `NativeSignerBridge`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_createSigner(
    mut env: JNIEnv,
    _class: JClass,
    bridge: JObject,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Ok(global) = env.new_global_ref(&bridge) else {
            return 0;
        };
        let ctx = Box::into_raw(Box::new(KotlinSignerCtx { bridge: global }));
        let handle = unsafe {
            dash_sdk_signer_create_with_ctx(
                ctx as *mut c_void,
                sign_async_trampoline,
                can_sign_trampoline,
                Some(destroy_trampoline),
            )
        };
        handle as jlong
    })
}

/// Destroy a signer from `createSigner`; drops the bridge GlobalRef.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_destroySigner(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    guard(&mut env, (), |_| unsafe {
        dash_sdk_signer_destroy(handle as *mut SignerHandle)
    });
}

/// Complete an in-flight sign request. Exactly one of
/// `signature`/`errorMessage` should be non-null; a null signature with a
/// null error is treated as a generic failure. `errorCode` is a
/// `DashSDKSignerErrorCode` discriminant classifying the failure (0 =
/// generic; ignored on success) — the structured discriminator of
/// dashpay/platform#4060 finding 7. The token is consumed — calling twice
/// with the same token is undefined and prevented on the Kotlin side.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_completeSign(
    mut env: JNIEnv,
    _class: JClass,
    token: jlong,
    signature: JByteArray,
    error_code: jint,
    error_message: JString,
) {
    guard(&mut env, (), |env| {
        if token == 0 {
            return;
        }
        let pending = unsafe { Box::from_raw(token as *mut PendingSign) };

        if !signature.is_null() {
            if let Ok(bytes) = env.convert_byte_array(&signature) {
                unsafe {
                    (pending.completion)(
                        pending.completion_ctx,
                        bytes.as_ptr(),
                        bytes.len(),
                        0,
                        ptr::null(),
                    );
                }
                return;
            }
            let _ = env.exception_clear();
            unsafe { complete_with_error(*pending, 0, "signature marshalling failed") };
            return;
        }

        let message: String = if error_message.is_null() {
            String::from("signing failed")
        } else {
            read_jstring(env, &error_message).unwrap_or_else(|_| {
                let _ = env.exception_clear();
                String::from("signing failed")
            })
        };
        unsafe { complete_with_error(*pending, error_code, &message) };
    });
}

/// Whether [`Java_org_dashfoundation_dashsdk_ffi_SignerNative_signWithIdentityPrivateKey`]
/// signs for an identity key of the DPP `key_type`: Rust's answer
/// (`dash_sdk_identity_private_key_signs_key_type`), true for the two ECDSA secp256k1 key types
/// and the post-quantum signature types (`ML_DSA_44`, 12, among them) and false for
/// `ECDSA_P384` and `ML_DSA_65_ECDSA_P384`,
/// so the Kotlin signer keeps no list of key types. A value outside a byte is no key type and
/// is `false`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_identityPrivateKeySignsKeyType(
    mut env: JNIEnv,
    _class: JClass,
    key_type: jint,
) -> jboolean {
    guard(&mut env, 0, |_env| {
        u8::try_from(key_type)
            .is_ok_and(|key_type| unsafe { dash_sdk_identity_private_key_signs_key_type(key_type) })
            as jboolean
    })
}

/// Whether `private_key` is the private key of the identity key of the DPP `key_type` whose
/// data is `public_key`, without signing anything: platform-wallet-ffi's
/// `dash_sdk_identity_private_key_match`, the wallet's one rule, for every key type a private
/// key can belong to (EdDSA, BLS, ML-KEM, `ECDSA_P384`, `ML_DSA_65_ECDSA_P384` and
/// `ML_KEM_768_ECDH_P384` included).
/// Returns its discriminant:
/// `0` matches, `1` does not match (another key's private key, or one of the wrong size for the
/// type), `2` cannot be checked (a script hash key, a byte that is no key type, a value outside
/// a byte, an argument JNI cannot read, or any other failure; never a mismatch). Throws
/// nothing. The private key is copied into a buffer zeroed as soon as the call returns; the
/// caller zeroes its array.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_identityPrivateKeyMatch(
    mut env: JNIEnv,
    _class: JClass,
    key_type: jint,
    public_key: JByteArray,
    private_key: JByteArray,
    network: jint,
) -> jint {
    let cannot_check = IdentityPrivateKeyMatchFFI::CannotCheck as jint;
    guard(&mut env, cannot_check, |env| {
        let Ok(key_type) = u8::try_from(key_type) else {
            return cannot_check;
        };
        // The public key first and the private key last, each read short-circuiting: after a
        // failed read an exception may be pending, and CheckJNI aborts on any further JNI call.
        let Ok(public_key) = env.convert_byte_array(&public_key) else {
            let _ = env.exception_clear();
            return cannot_check;
        };
        let Ok(private_key) = env.convert_byte_array(&private_key).map(Zeroizing::new) else {
            let _ = env.exception_clear();
            return cannot_check;
        };
        let matched = unsafe {
            dash_sdk_identity_private_key_match(
                key_type,
                public_key.as_ptr(),
                public_key.len(),
                private_key.as_ptr(),
                private_key.len(),
                net_from_ord(network),
            )
        };
        // Rust read the key in place and kept no copy; zero this one now.
        drop(private_key);
        matched as jint
    })
}

/// One-shot sign for an identity key with the private key stored for it, in the scheme of the
/// key's type: `dash_sdk_sign_with_identity_private_key`, the route `KeychainSigner.swift`
/// takes, so no crypto runs in the language layer. `public_key` is the key's data as the
/// identity holds it, the bytes the signer callback received; Rust checks the private key is
/// that key's before signing.
///
/// Throws `DashSDKException` with the FFI error code on failure: `InvalidParameter` for a key
/// type Rust does not sign this way (a value outside a byte included), `NotFound` for a private
/// key that is not the key's or not of the size its type takes, and `CryptoError` for a failed
/// signature. The private key is copied into a buffer zeroed as soon as the call returns; the
/// caller zeroes its array.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_signWithIdentityPrivateKey(
    mut env: JNIEnv,
    _class: JClass,
    key_type: jint,
    public_key: JByteArray,
    private_key: JByteArray,
    network: jint,
    data: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let invalid_parameter = DashSDKErrorCode::InvalidParameter as i32;
        let Ok(key_type) = u8::try_from(key_type) else {
            throw_sdk_exception(
                env,
                invalid_parameter,
                &format!("{key_type} is no identity key type"),
            );
            return ptr::null_mut();
        };
        // The non-secret arguments first and the private key last, each read short-circuiting:
        // after a failed read an exception may be pending, and CheckJNI aborts on any further
        // JNI call.
        let Ok(public_key) = env.convert_byte_array(&public_key) else {
            let _ = env.exception_clear();
            throw_sdk_exception(env, invalid_parameter, "invalid signer arguments");
            return ptr::null_mut();
        };
        let Ok(payload) = env.convert_byte_array(&data) else {
            let _ = env.exception_clear();
            throw_sdk_exception(env, invalid_parameter, "invalid signer arguments");
            return ptr::null_mut();
        };
        let Ok(private_key) = env.convert_byte_array(&private_key).map(Zeroizing::new) else {
            let _ = env.exception_clear();
            throw_sdk_exception(env, invalid_parameter, "invalid signer arguments");
            return ptr::null_mut();
        };

        let signed = unsafe {
            dash_sdk_sign_with_identity_private_key(
                key_type,
                public_key.as_ptr(),
                public_key.len(),
                private_key.as_ptr(),
                private_key.len(),
                payload.as_ptr(),
                payload.len(),
                net_from_ord(network),
            )
        };
        // Rust read the key in place and kept no copy; zero this one now.
        drop(private_key);

        unsafe { unwrap_signature(env, signed) }
            .map(|arr| arr.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// A signer of one raw secp256k1 private key: `dash_sdk_signer_create_from_private_key`, the
/// first of the three calls `RawKeySigner.sign` (`KeyWallet/KeyManager.swift`) makes. Returns
/// the handle, which the caller frees with `destroySigner` (`dash_sdk_signer_destroy`).
///
/// Throws `DashSDKException` with the FFI error code: `InvalidParameter` for a key that is not
/// 32 bytes or not a valid secp256k1 scalar. The private key is copied into a buffer zeroed as
/// soon as the call returns (Rust keeps its own zeroizing copy in the signer); the caller zeroes
/// its array.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_signerCreateFromPrivateKey(
    mut env: JNIEnv,
    _class: JClass,
    private_key: JByteArray,
    network: jint,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Ok(private_key) = env.convert_byte_array(&private_key).map(Zeroizing::new) else {
            let _ = env.exception_clear();
            throw_sdk_exception(
                env,
                DashSDKErrorCode::InvalidParameter as i32,
                "invalid signer arguments",
            );
            return 0;
        };
        let created = unsafe {
            dash_sdk_signer_create_from_private_key(
                private_key.as_ptr(),
                private_key.len(),
                net_from_ord(network),
            )
        };
        drop(private_key);
        unsafe { unwrap_handle(env, created) }
    })
}

/// Sign `data` with a signer made by `signerCreateFromPrivateKey`: `dash_sdk_signer_sign`, the
/// second call `RawKeySigner.sign` makes (Rust hashes `data` with SHA256d and returns the
/// compact recoverable ECDSA signature). Throws `DashSDKException` with the FFI error code:
/// `InvalidParameter` for a null handle, `CryptoError` when signing failed.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_signerSign(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    data: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(payload) = env.convert_byte_array(&data) else {
            let _ = env.exception_clear();
            throw_sdk_exception(
                env,
                DashSDKErrorCode::InvalidParameter as i32,
                "invalid signer arguments",
            );
            return ptr::null_mut();
        };
        let signed = unsafe {
            dash_sdk_signer_sign(handle as *mut SignerHandle, payload.as_ptr(), payload.len())
        };
        unsafe { unwrap_signature(env, signed) }
            .map(|arr| arr.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// One-shot derive-then-sign for platform-address keys — the Kotlin
/// counterpart of `KeychainSigner.signPlatformAddressOnDemand` on iOS.
///
/// Platform-payment address private keys are NEVER persisted (the
/// production wallet is external-signable: it holds only account XPUBs, no
/// root xpriv). They are derivation outputs of `(mnemonic, derivationPath)`
/// and exist only for the duration of one signing call. The
/// `Signer<PlatformAddress>` branch of the FFI vtable (`key_type == 0xFF`)
/// therefore cannot look up a stored key by address hash the way the
/// identity-key branch does — it must derive on demand.
///
/// This wraps the existing `dash_sdk_sign_with_mnemonic_and_path` FFI: the
/// mnemonic + derivation path go in, only the signature comes back. The
/// derived key never crosses JNI as bytes — both the seed and the derived
/// scalar are held in Rust-owned `Zeroizing` buffers and scrubbed before
/// return. Platform addresses are always ECDSA secp256k1 P2PKH, so the key
/// type is hardcoded to `ECDSA_SECP256K1 = 0` inside the FFI.
///
/// Caller (`KeystoreSigner`) is responsible for pulling the path off the
/// `PlatformAddressEntity.derivationPath` row and the mnemonic off
/// `WalletStorage.retrieveMnemonicUtf8(walletId)` per signing call, exactly as
/// the Swift caller does. Throws `DashSDKException` on any derivation /
/// signing failure.
///
/// The mnemonic crosses JNI as raw UTF-8 `byte[]` (never a `java.lang.String`,
/// which cannot be scrubbed): the caller owns and zeroes the array after the
/// call, and Rust holds the only remaining copy in a scrubbed `CString`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SignerNative_signWithMnemonicAndPathInto(
    mut env: JNIEnv,
    _class: JClass,
    mnemonic_utf8: JByteArray,
    derivation_path: JString,
    network: jint,
    data: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Decode the non-secret arguments FIRST, the mnemonic LAST: a
        // sibling-conversion failure must never orphan an already-decoded
        // plaintext copy of the phrase.
        // Each read short-circuits: after a failed read an exception may be
        // pending, and CheckJNI aborts on any further JNI call.
        let path_c = match read_jcstring(env, &derivation_path) {
            Ok(path_c) => path_c,
            Err(JCStringError::InteriorNul) => {
                // Interior NULs would truncate the C string mid-derivation-path;
                // reject rather than silently sign under a wrong path.
                throw_sdk_exception(env, 1, "derivation path contained an interior NUL");
                return ptr::null_mut();
            }
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "invalid mnemonic-sign arguments");
                return ptr::null_mut();
            }
        };
        let Ok(payload) = env.convert_byte_array(&data) else {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "invalid mnemonic-sign arguments");
            return ptr::null_mut();
        };

        // Read the phrase into a `Zeroizing` buffer sized to N+1 and keep the
        // plaintext inside it end-to-end: reject interior NULs, NUL-terminate in
        // place (the spare slot means `push` never reallocates), and hand the
        // FFI a pointer straight into this buffer. Routing the secret through a
        // `CString` instead would move it into a plain (non-`Zeroizing`)
        // allocation whose `into_boxed_slice` shrink-to-fit can silently realloc
        // and free the plaintext UNSCRUBBED; keeping it in the `Zeroizing`
        // buffer means it is scrubbed on drop AND on any panic unwind, across
        // the FFI call. (`convert_byte_array` is avoided for the same reason —
        // its capacity==len buffer would force such a realloc.)
        let n = match env.get_array_length(&mnemonic_utf8) {
            Ok(len) if len >= 0 => len as usize,
            _ => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "invalid mnemonic argument");
                return ptr::null_mut();
            }
        };
        let mut mnemonic_bytes: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(n + 1));
        mnemonic_bytes.resize(n, 0);
        {
            // `get_byte_array_region` copies straight into Rust memory (no
            // pinned JVM buffer). jbyte is i8; the Vec is u8 — same layout.
            let dst = unsafe {
                std::slice::from_raw_parts_mut(mnemonic_bytes.as_mut_ptr().cast::<i8>(), n)
            };
            if env.get_byte_array_region(&mnemonic_utf8, 0, dst).is_err() {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "invalid mnemonic argument");
                return ptr::null_mut();
            }
        }
        // An interior NUL would truncate the phrase at the C boundary; reject it
        // rather than sign under a partial phrase. Then NUL-terminate in place —
        // capacity is already N+1, so this `push` cannot reallocate.
        if mnemonic_bytes.contains(&0) {
            throw_sdk_exception(env, 1, "mnemonic contained an interior NUL");
            return ptr::null_mut();
        }
        mnemonic_bytes.push(0);

        let network = net_from_ord(network);

        // ECDSA compact-recoverable signatures are 65 bytes; 128 leaves
        // headroom without an ABI change (matches the Swift buffer).
        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err_tag: u8 = 0;
        // Platform addresses are always ECDSA secp256k1 (`KeyType::ECDSA_SECP256K1 = 0`).
        let ecdsa_secp256k1_key_type: u8 = 0;

        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_and_path(
                mnemonic_bytes.as_ptr().cast::<std::os::raw::c_char>(),
                ptr::null(), // empty passphrase
                path_c.as_ptr(),
                payload.as_ptr(),
                payload.len(),
                ecdsa_secp256k1_key_type,
                network,
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len as *mut usize,
                &mut err_tag as *mut u8,
            )
        };

        // The secret this function holds is the mnemonic; scrub it the instant
        // signing is done — dropping the `Zeroizing` buffer zeroes the sole
        // Rust-side copy. The caller's `byte[]` is scrubbed Kotlin-side; no
        // un-scrubbable `String` of the phrase exists.
        drop(mnemonic_bytes);

        if rc != 0 || err_tag != SIGN_WITH_MNEMONIC_OK {
            throw_sdk_exception(env, 1, &format!("derive-and-sign failed (tag {err_tag})"));
            return ptr::null_mut();
        }

        let result = env
            .byte_array_from_slice(&sig_buf[..sig_len])
            .map(|arr| arr.into_raw())
            .unwrap_or(ptr::null_mut());
        // Scrub the local signature copy is unnecessary (signatures are
        // public), but wipe the buffer for tidiness / parity with Swift.
        sig_buf.iter_mut().for_each(|b| *b = 0);
        result
    })
}
