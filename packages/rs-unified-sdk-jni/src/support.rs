//! Shared JNI plumbing: JVM caching, panic guards, exception throwing.

use jni::errors::{Error as JniError, JniError as JniCallError};
use jni::objects::{GlobalRef, JObject, JObjectArray, JString, JThrowable, JValue};
use jni::sys::{jbyteArray, jint, jlong, jlongArray, jstring};
use jni::{JNIEnv, JavaVM};
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIConsensusErrorKind,
    PlatformWalletFFIPaymentDelivery, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    contact_request_destroy, established_contact_destroy, MissingShieldedAddressFFI,
};
use rs_sdk_ffi::{DashSDKConsensusErrorKind, DashSDKErrorCode, FFINetwork};
use std::ffi::{CStr, CString};
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::OnceLock;
use zeroize::{Zeroize, Zeroizing};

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
/// the wallet allows a retry, under `LockHeld` the held asset lock's
/// outpoint as 36 raw bytes (`txid_le[32] || vout_le[4]`, `null` otherwise),
/// and whether hosts show it as Platform's refusal (`platform_refusal`) go to
/// the exception as well, so Kotlin reads them instead of deciding from the
/// message or from lists of codes.
pub fn throw_pwffi_result(env: &mut JNIEnv, result: &PlatformWalletFFIResult) {
    let message = pwffi_message(result);
    let fallback = fallback_for(result.payment_delivery);
    throw_built_sdk_exception_or(env, &message, fallback, |env| {
        build_pwffi_exception(env, result, &message)
    });
}

/// What [`throw_pwffi_result`] throws for a result of class `delivery` when
/// the JVM cannot build its exception (heap pressure): each class keeps its
/// meaning through an exception prepared at load. A payment that may have
/// left the wallet keeps its no-retry signal, and an unclassified failure (a
/// read, a refusal at the boundary) stays unclassified instead of reading as
/// a payment. Only a NOT_SENT refusal, which invites nothing either way,
/// falls back to a plain `RuntimeException`. A prepared exception carries no
/// consensus code, so it is never marked as Platform's refusal: a refusal
/// that falls back keeps only its class, which is what holds the payment.
fn fallback_for(delivery: PlatformWalletFFIPaymentDelivery) -> Fallback {
    match delivery {
        PlatformWalletFFIPaymentDelivery::MaybeSent
        | PlatformWalletFFIPaymentDelivery::LockHeld => Fallback::Prepared(&HANDBACK_PREPARED),
        PlatformWalletFFIPaymentDelivery::Unknown => Fallback::Prepared(&UNCLASSIFIED_PREPARED),
        PlatformWalletFFIPaymentDelivery::NotSent | PlatformWalletFFIPaymentDelivery::None => {
            Fallback::Runtime
        }
    }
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
    build_classified_exception(env, result.code as i32 + PWFFI_CODE_OFFSET, result, message)
}

/// A malformed recovery request still concerns an earlier signed payment.
/// Keep the JNI InvalidParameter code and the same fallback as a failed handback.
pub(crate) fn throw_recovery_input_error(env: &mut JNIEnv, message: &str) {
    let mut result = PlatformWalletFFIResult::pending_batch_recovery_failure(
        PlatformWalletFFIResultCode::ErrorInvalidParameter,
        message,
    );
    throw_built_sdk_exception_or(env, message, fallback_for(result.payment_delivery), |env| {
        build_classified_exception(
            env,
            DashSDKErrorCode::InvalidParameter as i32,
            &result,
            message,
        )
    });
    // SAFETY: the exception has copied the message. Freeing it clears the owned pointer.
    unsafe { platform_wallet_ffi_result_free(&mut result) };
    debug_assert!(result.message.is_null());
}

/// The JNI descriptor of the Kotlin `DashSDKException` constructor a
/// platform-wallet result is thrown through: code, message, consensus code,
/// consensus kind, payment delivery, retryable, held asset lock (36 raw
/// bytes or `null`), the Platform refusal marker and optional consensus detail. Kotlin's constructor
/// `(Int, String, Int, Int, Int, Boolean, ByteArray?, Boolean, String?)` must keep
/// this order; a mismatch fails only at runtime, in `FfiSmokeTest`.
const CLASSIFIED_EXCEPTION_SIGNATURE: &str = "(ILjava/lang/String;IIIZ[BZLjava/lang/String;)V";

fn build_classified_exception<'local>(
    env: &mut JNIEnv<'local>,
    code: jint,
    result: &PlatformWalletFFIResult,
    message: &str,
) -> jni::errors::Result<JObject<'local>> {
    // Consensus codes top out in the 40000s, far inside a `jint`.
    let consensus_code = jint::try_from(result.consensus_code).unwrap_or(jint::MAX);
    let held_asset_lock = held_asset_lock_of(result);
    let jmsg = env.new_string(message)?;
    let detail = java_detail(env, detail_text(result.consensus_detail()))?;
    let held = match &held_asset_lock {
        Some(bytes) => JObject::from(env.byte_array_from_slice(bytes)?),
        None => JObject::null(),
    };
    env.new_object(
        SDK_EXCEPTION_CLASS,
        CLASSIFIED_EXCEPTION_SIGNATURE,
        &[
            code.into(),
            (&jmsg).into(),
            consensus_code.into(),
            (result.consensus_kind as jint).into(),
            (result.payment_delivery as jint).into(),
            JValue::from(result.retryable),
            (&held).into(),
            // Rust's marker, read as it is: Kotlin never derives it.
            JValue::from(result.platform_refusal),
            (&detail).into(),
        ],
    )
}

/// The message of the handback failure JNI throws for a paid call's output
/// it cannot hand to Kotlin.
pub(crate) const HANDBACK_MESSAGE: &str =
    "the call succeeded but its result could not be handed to Kotlin";

/// The handback failure (`MaybeSent`, not retryable, under
/// `ErrorSerialization`), built once in [`crate::JNI_OnLoad`]. Throwing it
/// needs no allocation, so a payment that may have left the wallet keeps its
/// class when the JVM cannot build a fresh exception after the dispatch.
static HANDBACK_PREPARED: OnceLock<GlobalRef> = OnceLock::new();

/// The message of the unclassified failure JNI throws for a failure the
/// native wallet did not class when the JVM cannot build its exception.
const UNCLASSIFIED_MESSAGE: &str =
    "the call failed and its error could not be reported (out of memory)";

/// An unclassified failure (`Unknown`, not retryable, under `ErrorUnknown`),
/// built once in [`crate::JNI_OnLoad`] like [`HANDBACK_PREPARED`], for a
/// failure that no wallet error classed: it never reads as a payment.
static UNCLASSIFIED_PREPARED: OnceLock<GlobalRef> = OnceLock::new();

/// Build [`HANDBACK_PREPARED`] and [`UNCLASSIFIED_PREPARED`]; called from
/// [`crate::JNI_OnLoad`], and again for a slot it could not build when
/// Kotlin asks for them at load ([`prepared_fallbacks`]). Without the Kotlin SDK's exception class (the
/// library loaded on its own) nothing is prepared, and the fallback stays a
/// plain `RuntimeException`.
pub(crate) fn prepare_handback_failure(env: &mut JNIEnv) {
    prepare(
        env,
        PlatformWalletFFIResult::handback_failure(
            PlatformWalletFFIResultCode::ErrorSerialization,
            HANDBACK_MESSAGE,
        ),
        HANDBACK_MESSAGE,
        &HANDBACK_PREPARED,
    );
    prepare(
        env,
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorUnknown,
            UNCLASSIFIED_MESSAGE,
        ),
        UNCLASSIFIED_MESSAGE,
        &UNCLASSIFIED_PREPARED,
    );
}

/// Build the exception for `result` into `slot`, freeing `result`. A slot
/// already prepared is kept.
fn prepare(
    env: &mut JNIEnv,
    mut result: PlatformWalletFFIResult,
    message: &str,
    slot: &OnceLock<GlobalRef>,
) {
    if slot.get().is_some() {
        // SAFETY: `result` owns its message; it is freed once, here.
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        return;
    }
    let prepared = build_pwffi_exception(env, &result, message)
        .and_then(|exception| env.new_global_ref(exception));
    // SAFETY: `result` owns its message; it is freed once, here.
    unsafe { platform_wallet_ffi_result_free(&mut result) };
    // `NewGlobalRef` reports a failed allocation as a null reference, not as
    // an error: a null one is not cached, so a later preparation retries.
    let prepared = prepared.and_then(|global| {
        if global.as_obj().is_null() {
            Err(JniError::NullPtr("NewGlobalRef"))
        } else {
            Ok(global)
        }
    });
    match prepared {
        Ok(global) => {
            let _ = slot.set(global);
        }
        Err(error) => {
            let _ = env.exception_clear();
            // Every such failure that cannot be built later falls back to a
            // classless RuntimeException: say so once, where it is decided.
            log::warn!(
                "fallback exception \"{message}\" not prepared ({error}); a failure the \
                 JVM cannot hold will reach Kotlin without its payment class"
            );
        }
    }
}

/// Declares [`DELIVERIES`] from one list of payment-delivery classes, and
/// checks that list at compile time: a match over it must name every class,
/// so a class added to the FFI fails the build here until it is listed, and
/// each listed class must sit at the index of its discriminant, the index
/// Kotlin reads.
macro_rules! delivery_table {
    ($($class:ident),+ $(,)?) => {
        /// Every payment-delivery class at the index of its discriminant, the
        /// order of the table [`prepared_fallbacks`] hands to Kotlin.
        const DELIVERIES: &[PlatformWalletFFIPaymentDelivery] =
            &[$(PlatformWalletFFIPaymentDelivery::$class),+];

        const _: () = {
            // Exhaustive over the listed classes alone.
            const fn listed(delivery: PlatformWalletFFIPaymentDelivery) {
                match delivery {
                    $(PlatformWalletFFIPaymentDelivery::$class => {})+
                }
            }
            let mut index = 0;
            while index < DELIVERIES.len() {
                listed(DELIVERIES[index]);
                assert!(DELIVERIES[index] as usize == index);
                index += 1;
            }
        };
    };
}

delivery_table!(None, NotSent, MaybeSent, LockHeld, Unknown);

/// Prepare whichever of the fallback exceptions [`crate::JNI_OnLoad`] could
/// not build.
fn ensure_prepared(env: &mut JNIEnv) {
    if HANDBACK_PREPARED.get().is_none() || UNCLASSIFIED_PREPARED.get().is_none() {
        prepare_handback_failure(env);
    }
}

/// The prepared handback failure ([`HANDBACK_PREPARED`]), Rust's class for a
/// paid call's output that cannot reach Kotlin, or `null` when the JVM cannot
/// build it. Kotlin maps it once, at load, so it can report a paid output it
/// fails to read with Rust's class without allocating.
pub(crate) fn prepared_handback_failure<'local>(
    env: &mut JNIEnv<'local>,
) -> jni::errors::Result<JObject<'local>> {
    ensure_prepared(env);
    match HANDBACK_PREPARED.get() {
        Some(prepared) => env.new_local_ref(prepared.as_obj()),
        None => Ok(JObject::null()),
    }
}

/// What [`throw_pwffi_result`] falls back to for each payment-delivery class
/// ([`fallback_for`]), as an array of the prepared exceptions indexed by the
/// class's discriminant, `null` where the fallback is a plain
/// `RuntimeException`. Kotlin maps the table once, at load, and falls back
/// through it when the heap cannot hold the error it maps a failure to, so
/// the choice stays Rust's.
pub(crate) fn prepared_fallbacks<'local>(
    env: &mut JNIEnv<'local>,
) -> jni::errors::Result<JObjectArray<'local>> {
    ensure_prepared(env);
    let table = env.new_object_array(
        DELIVERIES.len() as jint,
        SDK_EXCEPTION_CLASS,
        JObject::null(),
    )?;
    for &delivery in DELIVERIES {
        let slot = match fallback_for(delivery) {
            Fallback::Prepared(slot) => slot,
            Fallback::Runtime => continue,
        };
        if let Some(prepared) = slot.get() {
            env.set_object_array_element(&table, delivery as jint, prepared.as_obj())?;
        }
    }
    Ok(table)
}

/// What [`throw_built_sdk_exception_or`] throws when the exception cannot be
/// built.
enum Fallback {
    /// A plain `RuntimeException` with the message.
    Runtime,
    /// The prepared exception when it exists, else a `RuntimeException`.
    Prepared(&'static OnceLock<GlobalRef>),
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

/// `values` as a Java long array; `null` with the JVM's exception pending when
/// it cannot make one.
pub fn long_array(env: &mut JNIEnv, values: &[jlong]) -> jlongArray {
    let Ok(array) = env.new_long_array(values.len() as i32) else {
        return ptr::null_mut();
    };
    if env.set_long_array_region(&array, 0, values).is_err() {
        return ptr::null_mut();
    }
    array.into_raw()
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

/// An unreadable optional detail must not replace the rejection.
pub(crate) fn detail_text(detail: Option<&CStr>) -> Option<&str> {
    detail?.to_str().ok()
}

fn java_detail<'local>(
    env: &mut JNIEnv<'local>,
    detail: Option<&str>,
) -> jni::errors::Result<JObject<'local>> {
    match detail {
        Some(text) => Ok(JObject::from(env.new_string(text)?)),
        None => Ok(JObject::null()),
    }
}

/// Throw `DashSDKException(code, message)`; falls back to a plain
/// `RuntimeException` if the class or constructor lookup fails (e.g. the
/// library is loaded outside the Kotlin SDK).
pub fn throw_sdk_exception(env: &mut JNIEnv, code: i32, message: &str) {
    throw_built_sdk_exception(env, message, |env| {
        let jmsg = env.new_string(message)?;
        env.new_object(
            SDK_EXCEPTION_CLASS,
            "(ILjava/lang/String;)V",
            &[code.into(), (&jmsg).into()],
        )
    });
}

/// The JNI descriptor of the Kotlin `DashSDKException` constructor an
/// rs-sdk-ffi error with a consensus rejection or a refusal receipt is thrown
/// through: code, message, consensus code, consensus kind, optional consensus
/// detail, optional refusal receipt JSON and optional JSON of the state around
/// the refusal's block. Kotlin's constructor
/// `(Int, String, Int, Int, String?, String?, String?)` must keep this order; a
/// mismatch fails only at runtime, in `FfiSmokeTest`.
pub(crate) const CONSENSUS_EXCEPTION_SIGNATURE: &str =
    "(ILjava/lang/String;IILjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V";

/// What rs-sdk-ffi wrote beside an error about the refusal it reports, as the
/// JSON texts it wrote: the verified receipt (`DashSDKError::refusal_receipt`)
/// and the state around the receipt's block
/// (`DashSDKError::refusal_state_around_block`). Passed to Kotlin as they are.
#[derive(Clone, Copy, Default)]
pub struct RefusalJson<'a> {
    pub receipt: Option<&'a str>,
    pub state_around_block: Option<&'a str>,
}

impl RefusalJson<'_> {
    /// Whether rs-sdk-ffi wrote anything about the refusal.
    pub fn is_empty(&self) -> bool {
        self.receipt.is_none() && self.state_around_block.is_none()
    }
}

/// Throw `DashSDKException(code, message, consensusCode, consensusKind, consensusDetail,
/// refusalReceipt, refusalStateAroundBlock)` for a failure that is a consensus
/// rejection or carries the verified receipt of a refusal (`consensus_code` 0
/// when it carries only the receipt). `consensus_kind` is the
/// discriminant of either FFI's kind (`PlatformWalletFFIConsensusErrorKind`
/// or rs-sdk-ffi's `DashSDKConsensusErrorKind`, held equal by the drift guard
/// at the top of this module), which Kotlin's `ConsensusErrorKind.fromNative`
/// decodes. `refusal` is the JSON rs-sdk-ffi wrote about the refusal, passed
/// as it is. Same `RuntimeException` fallback as [`throw_sdk_exception`].
pub fn throw_sdk_consensus_exception(
    env: &mut JNIEnv,
    code: i32,
    message: &str,
    consensus_code: u32,
    consensus_kind: jint,
    detail: Option<&str>,
    refusal: RefusalJson<'_>,
) {
    // Consensus codes top out in the 40000s, far inside a `jint`; one that
    // somehow is not goes out as `jint::MAX` rather than wrapping negative.
    let consensus_code = jint::try_from(consensus_code).unwrap_or(jint::MAX);
    throw_built_sdk_exception(env, message, |env| {
        let jmsg = env.new_string(message)?;
        let detail = java_detail(env, detail)?;
        let receipt = java_detail(env, refusal.receipt)?;
        let state_around_block = java_detail(env, refusal.state_around_block)?;
        env.new_object(
            SDK_EXCEPTION_CLASS,
            CONSENSUS_EXCEPTION_SIGNATURE,
            &[
                code.into(),
                (&jmsg).into(),
                consensus_code.into(),
                consensus_kind.into(),
                (&detail).into(),
                (&receipt).into(),
                (&state_around_block).into(),
            ],
        )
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
    if let Fallback::Prepared(slot) = fallback {
        if let Some(prepared) = slot.get() {
            // Thrown through the global reference itself, borrowed: a new
            // local one could fail to allocate (as a null) when the heap is
            // exhausted.
            let throwable: &JThrowable<'_> = prepared.as_obj().into();
            let rethrown = env.throw(throwable);
            if rethrown.is_ok() {
                return;
            }
            let _ = env.exception_clear();
        }
    }
    let _ = env.throw_new("java/lang/RuntimeException", message);
}

/// Why a Java `String` argument could not be read by [`read_jstring`].
#[derive(Debug)]
pub(crate) enum JStringError {
    /// The string could not be read: a null reference, a Java exception
    /// raised by the read (left pending for the caller to clear or
    /// propagate), or a buffer that could not be allocated.
    Jni(JniError),
    /// The string holds an unpaired UTF-16 surrogate, so it has no UTF-8
    /// form. Nothing is pending.
    MalformedUtf16,
}

impl fmt::Display for JStringError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JStringError::Jni(e) => write!(f, "could not be read: {e}"),
            JStringError::MalformedUtf16 => f.write_str("is not well-formed UTF-16"),
        }
    }
}

impl From<JStringError> for JniError {
    fn from(e: JStringError) -> Self {
        match e {
            JStringError::Jni(e) => e,
            JStringError::MalformedUtf16 => JniError::WrongJValueType(
                "well-formed UTF-16 String",
                "String with an unpaired surrogate",
            ),
        }
    }
}

/// Why a Java `String` argument could not be read as a C string by
/// [`read_jcstring`] or [`read_jcstring_zeroizing`].
#[derive(Debug)]
pub(crate) enum JCStringError {
    /// The string could not be read or is not well-formed UTF-16; see
    /// [`JStringError`].
    Read(JStringError),
    /// The string holds U+0000, which a C string cannot carry. Nothing is
    /// pending.
    InteriorNul,
}

impl From<JStringError> for JCStringError {
    fn from(e: JStringError) -> Self {
        JCStringError::Read(e)
    }
}

impl fmt::Display for JCStringError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JCStringError::Read(e) => e.fmt(f),
            JCStringError::InteriorNul => f.write_str("contains a NUL character"),
        }
    }
}

impl From<JCStringError> for JniError {
    fn from(e: JCStringError) -> Self {
        match e {
            JCStringError::Read(e) => e.into(),
            JCStringError::InteriorNul => {
                JniError::WrongJValueType("String without interior NUL", "String with NUL")
            }
        }
    }
}

/// Read a Java `String` as UTF-8, rejecting an unpaired surrogate.
///
/// `JNIEnv::get_string(..).into()` decodes Java's modified UTF-8 and, when
/// that fails, silently falls back to a lossy conversion, so a string with an
/// unpaired surrogate reaches Rust as different text (U+FFFD in its place).
/// Every string argument goes through this helper instead: it copies the
/// UTF-16 code units with `GetStringRegion` and decodes them strictly, so
/// malformed input is refused rather than rewritten, whichever way the VM
/// encodes modified UTF-8.
///
/// After a failed read it makes no further JNI call, so a pending exception
/// is never followed by one (CheckJNI aborts on that). The code units are
/// validated before any text is decoded, the output is allocated once at its
/// exact size, and the UTF-16 copy is zeroed before it is dropped, since one
/// argument is a mnemonic.
pub(crate) fn read_jstring(env: &mut JNIEnv, s: &JString) -> Result<String, JStringError> {
    if s.is_null() {
        return Err(JStringError::Jni(JniError::NullPtr("read_jstring string")));
    }
    let mut units = read_utf16_units(env, s)?;
    let decoded = decode_utf16_strict(&units);
    units.zeroize();
    decoded
}

fn read_utf16_units(env: &mut JNIEnv, s: &JString) -> Result<Vec<u16>, JStringError> {
    let raw = env.get_raw();
    // SAFETY: `raw` is this thread's live `JNIEnv` and its function table is
    // valid for the thread's lifetime.
    let functions = unsafe { ((**raw).GetStringLength, (**raw).GetStringRegion) };
    let (Some(string_length), Some(string_region)) = functions else {
        return Err(JStringError::Jni(JniError::JNIEnvMethodNotFound(
            "GetStringRegion",
        )));
    };
    // SAFETY: `s` is a live, non-null string reference (checked by the
    // caller); `GetStringLength` neither throws nor retains it.
    let length = unsafe { string_length(raw, s.as_raw()) };
    let capacity = usize::try_from(length)
        .map_err(|_| JStringError::Jni(JniError::JniCall(JniCallError::Other(length))))?;
    let mut units: Vec<u16> = Vec::new();
    if units.try_reserve_exact(capacity).is_err() {
        return Err(JStringError::Jni(JniError::JniCall(JniCallError::NoMemory)));
    }
    units.resize(capacity, 0);
    // SAFETY: `units` holds exactly `length` code units, which is what
    // `GetStringRegion` writes for the range `0..length` of `s`.
    unsafe { string_region(raw, s.as_raw(), 0, length, units.as_mut_ptr()) };
    if !matches!(env.exception_check(), Ok(false)) {
        units.zeroize();
        return Err(JStringError::Jni(JniError::JavaException));
    }
    Ok(units)
}

/// The UTF-8 length of `units` and whether they hold U+0000, or
/// [`JStringError::MalformedUtf16`] for an unpaired surrogate. Decodes
/// nothing, so it runs before any output is allocated.
fn utf8_len_strict(units: &[u16]) -> Result<(usize, bool), JStringError> {
    let mut utf8_len = 0usize;
    let mut has_nul = false;
    for c in char::decode_utf16(units.iter().copied()) {
        match c {
            Ok(c) => {
                utf8_len += c.len_utf8();
                has_nul |= c == '\0';
            }
            Err(_) => return Err(JStringError::MalformedUtf16),
        }
    }
    Ok((utf8_len, has_nul))
}

/// Strict UTF-16 to UTF-8: an unpaired surrogate is an error, never U+FFFD.
///
/// Validates every code unit before allocating, then reserves the output
/// once at its exact size, so a rejected string leaves no decoded prefix
/// behind and an accepted one never reallocates.
fn decode_utf16_strict(units: &[u16]) -> Result<String, JStringError> {
    let (utf8_len, _) = utf8_len_strict(units)?;
    let mut out = String::new();
    if out.try_reserve_exact(utf8_len).is_err() {
        return Err(JStringError::Jni(JniError::JniCall(JniCallError::NoMemory)));
    }
    // Every item is `Ok`: `utf8_len_strict` returned on the first error.
    out.extend(char::decode_utf16(units.iter().copied()).filter_map(Result::ok));
    Ok(out)
}

/// Strict UTF-16 to a NUL-terminated UTF-8 buffer: an unpaired surrogate or
/// an interior NUL is an error. The buffer is reserved once, fallibly, at its
/// exact size including the terminator, so it never reallocates and a
/// `CString` built from it adopts it as is.
fn encode_c_string_strict(units: &[u16]) -> Result<Vec<u8>, JCStringError> {
    let (utf8_len, has_nul) = utf8_len_strict(units)?;
    if has_nul {
        return Err(JCStringError::InteriorNul);
    }
    let mut out: Vec<u8> = Vec::new();
    if out.try_reserve_exact(utf8_len + 1).is_err() {
        return Err(JStringError::Jni(JniError::JniCall(JniCallError::NoMemory)).into());
    }
    let mut buf = [0u8; 4];
    // Every item is `Ok`: `utf8_len_strict` returned on the first error.
    for c in char::decode_utf16(units.iter().copied()).filter_map(Result::ok) {
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }
    buf.zeroize();
    out.push(0);
    Ok(out)
}

/// The non-null Java string `s` as a NUL-terminated UTF-8 buffer
/// ([`encode_c_string_strict`]), with the UTF-16 copy zeroed.
fn read_jcstring_bytes(env: &mut JNIEnv, s: &JString) -> Result<Vec<u8>, JCStringError> {
    if s.is_null() {
        return Err(JStringError::Jni(JniError::NullPtr("read_jcstring string")).into());
    }
    let mut units = read_utf16_units(env, s)?;
    let encoded = encode_c_string_strict(&units);
    units.zeroize();
    encoded
}

/// Read a Java `String` argument as a `CString` for a C call: as
/// [`read_jstring`], and a string holding U+0000 is
/// [`JCStringError::InteriorNul`] rather than truncated.
///
/// The terminator is part of the one fallible allocation, so no step after
/// the read can abort on allocation failure or leave an earlier copy behind.
pub(crate) fn read_jcstring(env: &mut JNIEnv, s: &JString) -> Result<CString, JCStringError> {
    let bytes = read_jcstring_bytes(env, s)?;
    // The bytes end in their only NUL, so this adopts the buffer without
    // copying it; the error arm cannot be reached.
    CString::from_vec_with_nul(bytes).map_err(|_| JCStringError::InteriorNul)
}

/// [`read_jcstring`] for a secret (a mnemonic): the NUL-terminated bytes in a
/// buffer that is zeroed when dropped. Pass `as_ptr()` to the C call and keep
/// the buffer alive until it returns; no other copy of the text is left in
/// Rust memory.
pub(crate) fn read_jcstring_zeroizing(
    env: &mut JNIEnv,
    s: &JString,
) -> Result<Zeroizing<Vec<u8>>, JCStringError> {
    read_jcstring_bytes(env, s).map(Zeroizing::new)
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

/// The longs a send of a contact request through a key exchange returns: the request's handle, then
/// which outcome it is, one of the C interface's `KEY_EXCHANGE_REQUEST_OUTCOME_*` numbers.
pub(crate) fn contact_send_longs(request: Handle, outcome: u8) -> [i64; 2] {
    [request as i64, i64::from(outcome)]
}

/// The longs a send of a contact request of DashPay's older types returns: the request's handle, one
/// of the C interface's `CONTACT_REQUEST_OUTCOME_*` numbers, then why the request that was sent
/// carries no shielded address ([`missing_address_longs`]).
pub(crate) fn older_contact_send_longs(
    request: Handle,
    outcome: u8,
    missing: MissingShieldedAddressFFI,
) -> [i64; 4] {
    let [reason, is_expected] = missing_address_longs(missing);
    [request as i64, i64::from(outcome), reason, is_expected]
}

/// The longs an accept with a reply of DashPay's older types returns: the contact's handle, then why
/// the reply that was sent carries no shielded address ([`missing_address_longs`]).
pub(crate) fn accepted_contact_longs(
    contact: Handle,
    missing: MissingShieldedAddressFFI,
) -> [i64; 3] {
    let [reason, is_expected] = missing_address_longs(missing);
    [contact as i64, reason, is_expected]
}

/// One of the C interface's `MISSING_SHIELDED_ADDRESS_*` numbers, then 1 where the reason is nothing
/// to tell the user and 0 where it is.
fn missing_address_longs(missing: MissingShieldedAddressFFI) -> [i64; 2] {
    [i64::from(missing.reason), i64::from(missing.is_expected)]
}

/// `longs`, which start with the handle of a request that was sent, as an array. Where the array
/// cannot be made, the request is released and an exception says that it may have been paid for,
/// never a bare allocation error.
pub(crate) fn hand_back_sent_request(env: &mut JNIEnv, longs: &[i64]) -> jlongArray {
    hand_back_paid_longs(env, longs, |request| contact_request_destroy(request))
}

/// [`hand_back_sent_request`] for `longs` that start with the handle of a contact that was accepted.
pub(crate) fn hand_back_accepted_contact(env: &mut JNIEnv, longs: &[i64]) -> jlongArray {
    hand_back_paid_longs(env, longs, |contact| {
        // SAFETY: takes a handle, which the storage looks up
        unsafe { established_contact_destroy(contact) }
    })
}

fn hand_back_paid_longs(
    env: &mut JNIEnv,
    longs: &[i64],
    destroy: impl FnOnce(Handle) -> PlatformWalletFFIResult,
) -> jlongArray {
    let handed_back = env.new_long_array(longs.len() as i32).and_then(|out| {
        env.set_long_array_region(&out, 0, longs)?;
        Ok(out.into_raw())
    });
    handed_back.unwrap_or_else(|_| {
        if let Some(handle) = longs.first() {
            let mut destroyed = destroy(*handle as Handle);
            unsafe { platform_wallet_ffi_result_free(&mut destroyed) };
        }
        throw_handback_failure(
            env,
            PlatformWalletFFIResultCode::ErrorSerialization,
            HANDBACK_MESSAGE,
        );
        ptr::null_mut()
    })
}

#[cfg(test)]
mod tests {
    use super::{
        decode_utf16_strict, detail_text, encode_c_string_strict, fallback_for, net_from_ord,
        Fallback, JCStringError, JStringError, HANDBACK_MESSAGE, HANDBACK_PREPARED,
        UNCLASSIFIED_MESSAGE, UNCLASSIFIED_PREPARED,
    };
    use platform_wallet_ffi::{
        platform_wallet_ffi_result_free, PlatformWalletFFIPaymentDelivery, PlatformWalletFFIResult,
        PlatformWalletFFIResultCode,
    };
    use rs_sdk_ffi::FFINetwork;

    #[test]
    fn should_hand_back_a_send_as_its_handle_and_its_outcome() {
        use super::contact_send_longs;
        use platform_wallet_ffi::{
            KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT, KEY_EXCHANGE_REQUEST_OUTCOME_SENT,
        };
        for (outcome, number) in [
            (KEY_EXCHANGE_REQUEST_OUTCOME_SENT, 0),
            (KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT, 1),
        ] {
            assert_eq!(contact_send_longs(41, outcome), [41, number]);
        }
    }

    /// Kotlin reads them by their place.
    #[test]
    fn should_hand_back_an_older_send_and_accept_with_why_the_address_is_missing() {
        use super::{accepted_contact_longs, older_contact_send_longs};
        use platform_wallet_ffi::{
            MissingShieldedAddressFFI, CONTACT_REQUEST_OUTCOME_ALREADY_SENT,
            CONTACT_REQUEST_OUTCOME_SENT, MISSING_SHIELDED_ADDRESS_IDENTITY_NOT_PROVED,
            MISSING_SHIELDED_ADDRESS_NETWORK_DOES_NOT_CARRY_IT,
        };
        let carried = MissingShieldedAddressFFI::default();
        let not_proved = MissingShieldedAddressFFI {
            reason: MISSING_SHIELDED_ADDRESS_IDENTITY_NOT_PROVED,
            is_expected: false,
        };
        let not_yet = MissingShieldedAddressFFI {
            reason: MISSING_SHIELDED_ADDRESS_NETWORK_DOES_NOT_CARRY_IT,
            is_expected: true,
        };
        for (outcome, missing, longs) in [
            (CONTACT_REQUEST_OUTCOME_SENT, carried, [41, 0, 0, 0]),
            (CONTACT_REQUEST_OUTCOME_SENT, not_proved, [41, 0, 4, 0]),
            (CONTACT_REQUEST_OUTCOME_SENT, not_yet, [41, 0, 1, 1]),
            (CONTACT_REQUEST_OUTCOME_ALREADY_SENT, carried, [41, 1, 0, 0]),
        ] {
            assert_eq!(older_contact_send_longs(41, outcome, missing), longs);
        }
        assert_eq!(accepted_contact_longs(43, carried), [43, 0, 0]);
        assert_eq!(accepted_contact_longs(43, not_proved), [43, 4, 0]);
        assert_eq!(accepted_contact_longs(43, not_yet), [43, 1, 1]);
    }

    #[test]
    fn should_pass_only_valid_utf8_detail_text() {
        assert_eq!(detail_text(None), None);
        assert_eq!(detail_text(Some(c"\xff")), None);
        assert_eq!(
            detail_text(Some(c"{\"action\":\"replace\"}")),
            Some("{\"action\":\"replace\"}")
        );
    }

    #[test]
    fn should_keep_recovery_input_errors_classified_and_clear_the_owned_message() {
        let mut result = PlatformWalletFFIResult::pending_batch_recovery_failure(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "invalid intent",
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(!result.retryable);
        assert!(!result.platform_refusal);
        assert!(!result.message.is_null());
        // SAFETY: the result owns this message and has not been freed.
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        assert!(result.message.is_null());
    }

    /// The results the prepared fallbacks are built from carry no consensus
    /// code, so neither is marked as Platform's refusal: the marker Kotlin
    /// reads off a fallback is `false`, and the class alone holds the payment.
    #[test]
    fn should_prepare_fallbacks_that_are_not_marked_as_platform_s_refusal() {
        let results = [
            PlatformWalletFFIResult::handback_failure(
                PlatformWalletFFIResultCode::ErrorSerialization,
                HANDBACK_MESSAGE,
            ),
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorUnknown,
                UNCLASSIFIED_MESSAGE,
            ),
        ];
        for mut result in results {
            assert_eq!(result.consensus_code, 0);
            assert!(!result.platform_refusal);
            // SAFETY: the result owns its message; it is freed once, here.
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }

    /// Under heap pressure only a possibly sent payment falls back to the
    /// prepared handback failure; an unclassified failure keeps its own
    /// prepared exception, so a failed read never reads as a payment.
    #[test]
    fn should_fall_back_to_the_prepared_exception_of_the_result_class() {
        let prepared = |delivery| match fallback_for(delivery) {
            Fallback::Prepared(slot) => Some(slot as *const _),
            Fallback::Runtime => None,
        };
        let handback = &HANDBACK_PREPARED as *const _;
        let unclassified = &UNCLASSIFIED_PREPARED as *const _;
        assert_eq!(
            prepared(PlatformWalletFFIPaymentDelivery::MaybeSent),
            Some(handback)
        );
        assert_eq!(
            prepared(PlatformWalletFFIPaymentDelivery::LockHeld),
            Some(handback)
        );
        assert_eq!(
            prepared(PlatformWalletFFIPaymentDelivery::Unknown),
            Some(unclassified)
        );
        assert_eq!(prepared(PlatformWalletFFIPaymentDelivery::NotSent), None);
        assert_eq!(prepared(PlatformWalletFFIPaymentDelivery::None), None);
    }

    #[test]
    fn net_from_ord_matches_kotlin_ffi_values() {
        assert_eq!(net_from_ord(0), FFINetwork::Mainnet);
        assert_eq!(net_from_ord(1), FFINetwork::Testnet);
        assert_eq!(net_from_ord(2), FFINetwork::Devnet);
        assert_eq!(net_from_ord(3), FFINetwork::Regtest);
        assert_eq!(net_from_ord(-1), FFINetwork::Testnet, "unknown → Testnet");
    }

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn should_decode_well_formed_utf16_including_supplementary_characters() {
        for text in ["", "memo", "caf\u{e9}", "\u{1F600} pay", "a\u{0}b"] {
            let decoded = decode_utf16_strict(&utf16(text)).unwrap();
            assert_eq!(decoded, text);
            // Reserved once at the exact size: no reallocation left an
            // unwiped earlier buffer behind.
            assert_eq!(decoded.capacity(), text.len());
        }
    }

    #[test]
    fn should_reject_an_unpaired_surrogate_instead_of_replacing_it() {
        let lone_high = [u16::from(b'a'), 0xD800, u16::from(b'b')];
        let lone_low = [0xDC00, u16::from(b'a')];
        let trailing_high = [u16::from(b'a'), 0xDBFF];
        let reversed_pair = [0xDE00, 0xD83D];
        for units in [&lone_high[..], &lone_low, &trailing_high, &reversed_pair] {
            assert!(matches!(
                decode_utf16_strict(units),
                Err(JStringError::MalformedUtf16)
            ));
        }
    }

    #[test]
    fn should_encode_a_c_string_with_its_terminator_in_one_exact_buffer() {
        for text in ["", "memo", "caf\u{e9}", "\u{1F600} pay"] {
            let bytes = encode_c_string_strict(&utf16(text)).unwrap();
            assert_eq!(&bytes[..text.len()], text.as_bytes());
            assert_eq!(bytes[text.len()..], [0]);
            // Reserved once with room for the terminator: `CString` adopts
            // the buffer without reallocating.
            assert_eq!(bytes.capacity(), text.len() + 1);
        }
    }

    #[test]
    fn should_refuse_a_c_string_with_an_interior_nul_or_an_unpaired_surrogate() {
        assert!(matches!(
            encode_c_string_strict(&utf16("a\u{0}b")),
            Err(JCStringError::InteriorNul)
        ));
        assert!(matches!(
            encode_c_string_strict(&utf16("\u{1F600}\u{0}")),
            Err(JCStringError::InteriorNul)
        ));
        // A malformed string is reported as malformed even beside a NUL.
        assert!(matches!(
            encode_c_string_strict(&[0, 0xD800]),
            Err(JCStringError::Read(JStringError::MalformedUtf16))
        ));
    }
}
