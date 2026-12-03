//! Shared JNI plumbing: JVM caching, panic guards, exception throwing.

use jni::objects::{GlobalRef, JObject, JThrowable, JValue};
use jni::sys::{jbyteArray, jint, jstring};
use jni::{JNIEnv, JavaVM};
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIConsensusErrorKind,
    PlatformWalletFFIPaymentDelivery, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use rs_sdk_ffi::{DashSDKConsensusErrorKind, FFINetwork};
use std::ffi::CStr;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::OnceLock;

/// The platform-wallet kind that shares each rs-sdk-ffi consensus kind's
/// meaning. The match is exhaustive, so a family added to one FFI alone
/// fails the build here.
const fn wallet_consensus_kind(
    kind: DashSDKConsensusErrorKind,
) -> PlatformWalletFFIConsensusErrorKind {
    match kind {
        DashSDKConsensusErrorKind::ConsensusErrorKindNone => {
            PlatformWalletFFIConsensusErrorKind::None
        }
        DashSDKConsensusErrorKind::ConsensusErrorKindBasic => {
            PlatformWalletFFIConsensusErrorKind::Basic
        }
        DashSDKConsensusErrorKind::ConsensusErrorKindSignature => {
            PlatformWalletFFIConsensusErrorKind::Signature
        }
        DashSDKConsensusErrorKind::ConsensusErrorKindFee => {
            PlatformWalletFFIConsensusErrorKind::Fee
        }
        DashSDKConsensusErrorKind::ConsensusErrorKindState => {
            PlatformWalletFFIConsensusErrorKind::State
        }
    }
}

const fn crosses_as_wallet_kind(kind: DashSDKConsensusErrorKind) -> bool {
    kind as i32 == wallet_consensus_kind(kind) as i32
}

/// Compile-time drift guard for the consensus kind discriminant.
///
/// Both FFIs hand a consensus rejection's kind to
/// [`throw_sdk_consensus_exception`] as its bare discriminant, and Kotlin's
/// `ConsensusErrorKind.fromNative` decodes it with one table. So every
/// `DashSDKConsensusErrorKind` must cross as the same number as the
/// `PlatformWalletFFIConsensusErrorKind` of the same family; a drift is a
/// build failure rather than a rejection Kotlin files under the wrong family.
const _: () = assert!(
    crosses_as_wallet_kind(DashSDKConsensusErrorKind::ConsensusErrorKindNone)
        && crosses_as_wallet_kind(DashSDKConsensusErrorKind::ConsensusErrorKindBasic)
        && crosses_as_wallet_kind(DashSDKConsensusErrorKind::ConsensusErrorKindSignature)
        && crosses_as_wallet_kind(DashSDKConsensusErrorKind::ConsensusErrorKindFee)
        && crosses_as_wallet_kind(DashSDKConsensusErrorKind::ConsensusErrorKindState),
    "rs-sdk-ffi's DashSDKConsensusErrorKind drifted from platform-wallet-ffi's \
     PlatformWalletFFIConsensusErrorKind; Kotlin decodes both with one table"
);

/// Offset added to every `PlatformWalletFFIResultCode` before it is thrown
/// as a `DashSDKException` code — see [`take_pwffi_error`].
///
/// platform-wallet-ffi's result codes (`PlatformWalletFFIResultCode`, 0–20 +
/// 98/99) occupy the SAME small-integer range as rs-sdk-ffi's
/// `DashSDKErrorCode` (1–10), which Kotlin's `DashSdkError.fromNative`
/// interprets. Throwing a raw platform-wallet code would collide: e.g.
/// `ErrorWalletOperation` (6) would surface to Kotlin as `CryptoError` (6),
/// and the retry-semantics-bearing codes (`ErrorShieldedNoRecordedAnchor`
/// = 19 retryable, `ErrorTransactionBroadcastUnconfirmed` = 20 do-NOT-retry)
/// would flatten into the `else -> InternalError` bucket, losing their
/// contract. Shifting into a dedicated `>= 1000` namespace lets
/// `DashSdkError.fromNative` route these to a distinct `PlatformWallet`
/// subtree (by subtracting the offset) while the native rs-sdk-ffi codes
/// stay in 1–10. Must stay in lockstep with
/// `DashSdkError.PLATFORM_WALLET_CODE_OFFSET` on the Kotlin side.
pub const PWFFI_CODE_OFFSET: i32 = 1000;

/// FFINetwork ordinal → enum (0=Mainnet, 2=Devnet, 3=Regtest, else
/// Testnet). Must stay in lockstep with Kotlin's `Network.ffiValue`.
///
/// This is the single shared mapping for every JNI module:
/// `platform_wallet_ffi::FFINetwork` is a re-export of `rs_sdk_ffi::FFINetwork`,
/// so the one helper serves callers regardless of which FFI crate they talk to.
pub fn net_from_ord(ord: i32) -> FFINetwork {
    match ord {
        0 => FFINetwork::Mainnet,
        2 => FFINetwork::Devnet,
        3 => FFINetwork::Regtest,
        _ => FFINetwork::Testnet,
    }
}

/// If `result` carries a non-`Success` code: throw `DashSDKException`,
/// free its message, and return `true` (the caller bails with its
/// default). On `Success` frees nothing (message is null) and returns
/// `false`.
///
/// The thrown exception code is the `PlatformWalletFFIResultCode` value
/// shifted by [`PWFFI_CODE_OFFSET`] so it never collides with the native
/// rs-sdk-ffi `DashSDKErrorCode` range Kotlin's `DashSdkError.fromNative`
/// also decodes. This is the single shared mapping used by every JNI module
/// that calls a platform-wallet-ffi entry point (mirrors `results::take_error`
/// for the rs-sdk-ffi side).
pub fn take_pwffi_error(env: &mut JNIEnv, mut result: PlatformWalletFFIResult) -> bool {
    if result.code == PlatformWalletFFIResultCode::Success {
        return false;
    }
    throw_pwffi_result(env, &result);
    // SAFETY: `result` is a fresh PlatformWalletFFIResult; free its message.
    unsafe { platform_wallet_ffi_result_free(&mut result) };
    true
}

/// Throw the `DashSDKException` for a non-`Success` `result`, leaving its
/// message for the caller to free. The exception code is the result code
/// shifted by [`PWFFI_CODE_OFFSET`]; the result's consensus rejection (code
/// and kind, `0` when it carries none), its payment-delivery class, whether
/// the wallet allows a retry and, under `LockHeld`, the held asset lock's
/// outpoint as 36 raw bytes (`txid_le[32] || vout_le[4]`, `null` otherwise)
/// go to the exception as well, so Kotlin reads them instead of deciding
/// from the message or from lists of codes.
pub fn throw_pwffi_result(env: &mut JNIEnv, result: &PlatformWalletFFIResult) {
    let message = pwffi_message(result);
    // A payment that may have left the wallet must keep its no-retry signal
    // even when the JVM cannot build this exception (heap pressure after the
    // dispatch): fall back to the exception prepared at load, not to a
    // classless `RuntimeException` that would read as a refusal.
    let fallback = if result.payment_delivery == PlatformWalletFFIPaymentDelivery::NotSent {
        Fallback::Runtime
    } else {
        Fallback::HandbackPrepared
    };
    throw_built_sdk_exception_or(env, &message, fallback, |env| {
        build_pwffi_exception(env, result, &message)
    });
}

/// The message `result` carries, or one naming its code when it has none.
fn pwffi_message(result: &PlatformWalletFFIResult) -> String {
    if result.message.is_null() {
        format!("platform-wallet error (code {})", result.code as i32)
    } else {
        // SAFETY: non-null message is a valid CString produced by the FFI.
        unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned()
    }
}

/// `DashSDKException` for `result` (see [`throw_pwffi_result`]).
fn build_pwffi_exception<'local>(
    env: &mut JNIEnv<'local>,
    result: &PlatformWalletFFIResult,
    message: &str,
) -> jni::errors::Result<JObject<'local>> {
    let code = result.code as i32 + PWFFI_CODE_OFFSET;
    // Consensus codes top out in the 40000s, far inside a `jint`.
    let consensus_code = jint::try_from(result.consensus_code).unwrap_or(jint::MAX);
    let held_asset_lock = held_asset_lock_of(result);
    let jmsg = env.new_string(message)?;
    let held = match &held_asset_lock {
        Some(bytes) => JObject::from(env.byte_array_from_slice(bytes)?),
        None => JObject::null(),
    };
    env.new_object(
        SDK_EXCEPTION_CLASS,
        "(ILjava/lang/String;IIIZ[B)V",
        &[
            code.into(),
            (&jmsg).into(),
            consensus_code.into(),
            (result.consensus_kind as jint).into(),
            (result.payment_delivery as jint).into(),
            JValue::from(result.retryable),
            (&held).into(),
        ],
    )
}

/// The message of the handback failure JNI throws for a paid call's output
/// it cannot hand to Kotlin.
const HANDBACK_MESSAGE: &str = "the call succeeded but its result could not be handed to Kotlin";

/// The handback failure (`MaybeSent`, not retryable, under
/// `ErrorSerialization`), built once in [`crate::JNI_OnLoad`]. Throwing it
/// needs no allocation, so a payment that may have left the wallet keeps its
/// class when the JVM cannot build a fresh exception after the dispatch.
static HANDBACK_PREPARED: OnceLock<GlobalRef> = OnceLock::new();

/// Build [`HANDBACK_PREPARED`]; called from [`crate::JNI_OnLoad`]. Without
/// the Kotlin SDK's exception class (the library loaded on its own) nothing
/// is prepared, and the fallback stays a plain `RuntimeException`.
pub(crate) fn prepare_handback_failure(env: &mut JNIEnv) {
    let failure = PlatformWalletFFIResult::handback_failure(
        PlatformWalletFFIResultCode::ErrorSerialization,
        HANDBACK_MESSAGE,
    );
    let prepared = build_pwffi_exception(env, &failure, HANDBACK_MESSAGE)
        .and_then(|exception| env.new_global_ref(exception));
    let mut failure = failure;
    // SAFETY: `failure` owns its message; it is freed once, here.
    unsafe { platform_wallet_ffi_result_free(&mut failure) };
    match prepared {
        Ok(global) => {
            let _ = HANDBACK_PREPARED.set(global);
        }
        Err(error) => {
            let _ = env.exception_clear();
            // Every handback that cannot be built later falls back to a
            // classless RuntimeException: say so once, where it is decided.
            log::warn!(
                "handback failure not prepared ({error}); a paid call's output \
                 the JVM cannot hold will reach Kotlin without its payment class"
            );
        }
    }
}

/// What [`throw_built_sdk_exception_or`] throws when the exception cannot be
/// built.
enum Fallback {
    /// A plain `RuntimeException` with the message.
    Runtime,
    /// [`HANDBACK_PREPARED`] when it exists, else a `RuntimeException`.
    HandbackPrepared,
}

/// Throw the wallet's handback failure (`MaybeSent`, not retryable) for the
/// output of a paid call that already succeeded but cannot be handed to
/// Kotlin: the call returned no output, or the JVM could not hold it. A JVM
/// exception a failed allocation left pending is replaced, since it would
/// reach Kotlin without the payment's class and read as a refusal.
pub fn throw_handback_failure(env: &mut JNIEnv, code: PlatformWalletFFIResultCode, message: &str) {
    let _ = env.exception_clear();
    let mut failure = PlatformWalletFFIResult::handback_failure(code, message);
    throw_pwffi_result(env, &failure);
    // SAFETY: `failure` owns its message; it is freed once, here.
    unsafe { platform_wallet_ffi_result_free(&mut failure) };
}

/// `value`, the output of a paid call that already succeeded, as a Java
/// string; `null` with the handback failure thrown when the JVM cannot
/// allocate it ([`throw_handback_failure`]).
pub fn paid_jstring(env: &mut JNIEnv, value: &str) -> jstring {
    match env.new_string(value) {
        Ok(string) => string.into_raw(),
        Err(_) => {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorSerialization,
                HANDBACK_MESSAGE,
            );
            ptr::null_mut()
        }
    }
}

/// `bytes`, the output of a paid call that already succeeded, as a Java
/// byte array; `null` with the handback failure thrown when the JVM cannot
/// allocate it ([`throw_handback_failure`]).
pub fn paid_byte_array(env: &mut JNIEnv, bytes: &[u8]) -> jbyteArray {
    match env.byte_array_from_slice(bytes) {
        Ok(array) => array.into_raw(),
        Err(_) => {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorSerialization,
                HANDBACK_MESSAGE,
            );
            ptr::null_mut()
        }
    }
}

/// The held asset lock of `result` under `LockHeld`, in the 36-byte raw
/// outpoint form (`txid_le[32] || vout_le[4]`) Kotlin's
/// `AssetLockBuiltOutPoint` decodes; `None` for any other delivery.
pub(crate) fn held_asset_lock_of(result: &PlatformWalletFFIResult) -> Option<[u8; 36]> {
    if result.payment_delivery != PlatformWalletFFIPaymentDelivery::LockHeld {
        return None;
    }
    let mut bytes = [0u8; 36];
    bytes[..32].copy_from_slice(&result.held_asset_lock.txid);
    bytes[32..].copy_from_slice(&result.held_asset_lock.vout.to_le_bytes());
    Some(bytes)
}

/// The process-wide JVM, cached in [`crate::JNI_OnLoad`]. Callback
/// trampolines use this to attach Tokio worker threads.
pub static JVM: OnceLock<JavaVM> = OnceLock::new();

/// JNI-internal name of the Kotlin exception type thrown for SDK errors.
pub const SDK_EXCEPTION_CLASS: &str = "org/dashfoundation/dashsdk/ffi/DashSDKException";

/// Throw `DashSDKException(code, message)`; falls back to a plain
/// `RuntimeException` if the class or constructor lookup fails (e.g. the
/// library is loaded outside the Kotlin SDK).
pub fn throw_sdk_exception(env: &mut JNIEnv, code: i32, message: &str) {
    throw_sdk_exception_with(env, code, message, "(ILjava/lang/String;)V", &[]);
}

/// Throw `DashSDKException(code, message, consensusCode, consensusKind)` for
/// a failure that is a consensus rejection. `consensus_kind` is the
/// discriminant of either FFI's kind (`PlatformWalletFFIConsensusErrorKind`
/// or rs-sdk-ffi's `DashSDKConsensusErrorKind`, held equal by the drift guard
/// at the top of this module), which Kotlin's `ConsensusErrorKind.fromNative`
/// decodes. Same `RuntimeException` fallback as [`throw_sdk_exception`].
pub fn throw_sdk_consensus_exception(
    env: &mut JNIEnv,
    code: i32,
    message: &str,
    consensus_code: u32,
    consensus_kind: jint,
) {
    // Consensus codes top out in the 40000s, far inside a `jint`; one that
    // somehow is not goes out as `jint::MAX` rather than wrapping negative.
    let consensus_code = jint::try_from(consensus_code).unwrap_or(jint::MAX);
    throw_sdk_exception_with(
        env,
        code,
        message,
        "(ILjava/lang/String;II)V",
        &[consensus_code, consensus_kind],
    );
}

/// Construct `DashSDKException` through the constructor `signature` names,
/// passing `code`, `message` and then `extra`, and throw it.
fn throw_sdk_exception_with(
    env: &mut JNIEnv,
    code: i32,
    message: &str,
    signature: &str,
    extra: &[jint],
) {
    throw_built_sdk_exception(env, message, |env| {
        let jmsg = env.new_string(message)?;
        let mut args: Vec<JValue> = vec![code.into(), (&jmsg).into()];
        args.extend(extra.iter().map(|value| JValue::from(*value)));
        env.new_object(SDK_EXCEPTION_CLASS, signature, &args)
    });
}

/// Throw the `DashSDKException` that `build` constructs; falls back to a
/// plain `RuntimeException(message)` if construction fails.
fn throw_built_sdk_exception<'local>(
    env: &mut JNIEnv<'local>,
    message: &str,
    build: impl FnOnce(&mut JNIEnv<'local>) -> jni::errors::Result<JObject<'local>>,
) {
    throw_built_sdk_exception_or(env, message, Fallback::Runtime, build);
}

/// [`throw_built_sdk_exception`] with the exception to throw when `build`
/// fails.
fn throw_built_sdk_exception_or<'local>(
    env: &mut JNIEnv<'local>,
    message: &str,
    fallback: Fallback,
    build: impl FnOnce(&mut JNIEnv<'local>) -> jni::errors::Result<JObject<'local>>,
) {
    // If an exception is already pending we must not call further JNI
    // functions that would themselves throw.
    if env.exception_check().unwrap_or(false) {
        return;
    }
    let thrown = build(env).and_then(|obj| env.throw(JThrowable::from(obj)));
    if thrown.is_ok() {
        return;
    }
    let _ = env.exception_clear();
    if let Fallback::HandbackPrepared = fallback {
        if let Some(prepared) = HANDBACK_PREPARED.get() {
            let rethrown = env
                .new_local_ref(prepared.as_obj())
                .and_then(|local| env.throw(JThrowable::from(local)));
            if rethrown.is_ok() {
                return;
            }
            let _ = env.exception_clear();
        }
    }
    let _ = env.throw_new("java/lang/RuntimeException", message);
}

/// Run an export body under `catch_unwind` so a Rust panic surfaces as a
/// Java `RuntimeException` instead of unwinding across the JNI boundary
/// (which is undefined behavior).
pub fn guard<T>(env: &mut JNIEnv, default: T, f: impl FnOnce(&mut JNIEnv) -> T) -> T {
    match catch_unwind(AssertUnwindSafe(|| f(env))) {
        Ok(value) => value,
        Err(panic) => {
            let msg = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "Rust panic in dash_sdk_jni".to_string());
            if !env.exception_check().unwrap_or(false) {
                let _ = env.throw_new("java/lang/RuntimeException", &msg);
            }
            default
        }
    }
}

#[cfg(test)]
mod tests {
    use super::net_from_ord;
    use rs_sdk_ffi::FFINetwork;

    #[test]
    fn net_from_ord_matches_kotlin_ffi_values() {
        assert_eq!(net_from_ord(0), FFINetwork::Mainnet);
        assert_eq!(net_from_ord(1), FFINetwork::Testnet);
        assert_eq!(net_from_ord(2), FFINetwork::Devnet);
        assert_eq!(net_from_ord(3), FFINetwork::Regtest);
        assert_eq!(net_from_ord(-1), FFINetwork::Testnet, "unknown → Testnet");
    }
}
