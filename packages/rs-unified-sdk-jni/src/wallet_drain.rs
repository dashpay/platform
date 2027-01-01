//! JNI bridge for the pooled Core to shielded drain ("Max"): preview,
//! execution and status by a durable operation id, and the recovery rules a
//! host applies to what they report.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.WalletDrainNative`,
//! driven by the `PlatformWalletManager.shieldedWalletDrain*` wrappers and
//! `org.dashfoundation.dashsdk.wallet.WalletDrainRules`. Swift counterpart:
//! `PlatformWalletManagerWalletDrain.swift`.
//!
//! Each export is one call into `platform_wallet_ffi::shielded_wallet_drain`.
//! Nothing is decided here: the amounts, the inputs, the operation's state
//! and what a host does with it all come from Rust's wallet.
//!
//! ## The execution's two results
//!
//! `platform_wallet_manager_shielded_fund_from_wallet_drain_v2_with_wait_result`
//! returns an error AND writes an outcome, and the two are complementary: an
//! error does not erase the asset lock's outpoint or allow a second drain. A
//! thrown exception could carry only one of them, so the execution and the
//! status read return both in one packed array (see [`pack_outcome`]) and
//! throw only for an argument that could not be read.
//!
//! The whole module compiles only under the `shielded` cargo feature.

#![allow(clippy::missing_safety_doc)]
#![cfg(feature = "shielded")]

use crate::support::{
    guard, held_asset_lock_of, net_from_ord, paid_byte_array, take_pwffi_error,
    throw_sdk_exception, PWFFI_CODE_OFFSET,
};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jlongArray, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::shielded_wallet_drain::{
    platform_wallet_manager_shielded_fund_from_wallet_drain_v2_with_wait_result,
    platform_wallet_manager_shielded_wallet_drain_preview,
    platform_wallet_manager_shielded_wallet_drain_status,
    platform_wallet_wallet_drain_attempt_finished, platform_wallet_wallet_drain_lock_listing,
    platform_wallet_wallet_drain_marker_decision,
    platform_wallet_wallet_drain_preview_allows_start,
    platform_wallet_wallet_drain_recovery_action, platform_wallet_wallet_drain_start_offered,
    platform_wallet_wallet_drain_status_during_host_call, WalletDrainOutcomeFFI,
    WalletDrainPreviewFFI,
};
use rs_sdk_ffi::MnemonicResolverHandle;
use std::ffi::CStr;
use std::ptr;

/// Bytes of a packed outcome before its error message: state (1),
/// has-outpoint flag (1), txid (32), vout (4), error code (4), consensus
/// code (4), consensus kind (4), payment delivery (4), retryable flag (1),
/// held-asset-lock flag (1), held asset lock (36), Platform refusal flag (1).
pub(crate) const OUTCOME_HEADER_LEN: usize = 1 + 1 + 32 + 4 + 4 + 4 + 4 + 4 + 1 + 1 + 36 + 1;

/// Number of `long`s in a packed preview: status, candidate input count,
/// candidate balance, pool fee, has-L1-fee flag, L1 fee, has-recipient flag,
/// recipient credits, has-lock-value flag, lock value.
pub(crate) const PREVIEW_LEN: usize = 10;

/// The error half of a packed outcome: `code` is 0 for success, otherwise
/// the result code shifted by [`PWFFI_CODE_OFFSET`]. It carries everything a
/// thrown `DashSDKException` would (see `support::throw_pwffi_result`),
/// the payment class included, so a failed drain reports the same class on
/// Kotlin as on Swift.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct OutcomeError {
    code: i32,
    consensus_code: u32,
    consensus_kind: i32,
    payment_delivery: i32,
    retryable: bool,
    held_asset_lock: Option<[u8; 36]>,
    /// The result's `platform_refusal`, read as Rust set it.
    platform_refusal: bool,
    message: String,
}

/// Copy the error out of `result` and free its message.
fn take_outcome_error(mut result: PlatformWalletFFIResult) -> OutcomeError {
    if result.code == PlatformWalletFFIResultCode::Success {
        return OutcomeError::default();
    }
    let message = if result.message.is_null() {
        format!("platform-wallet error (code {})", result.code as i32)
    } else {
        // SAFETY: a non-null message is a valid C string produced by the FFI.
        unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned()
    };
    let error = OutcomeError {
        code: result.code as i32 + PWFFI_CODE_OFFSET,
        consensus_code: result.consensus_code,
        consensus_kind: result.consensus_kind as i32,
        payment_delivery: result.payment_delivery as i32,
        retryable: result.retryable,
        held_asset_lock: held_asset_lock_of(&result),
        platform_refusal: result.platform_refusal,
        message,
    };
    // SAFETY: `result` is a fresh result this function owns.
    unsafe { platform_wallet_ffi_result_free(&mut result) };
    error
}

/// One outcome and the error returned beside it, in the layout
/// `WalletDrainOutcome.decode` reads: state, has-outpoint flag, the txid in
/// wire order, then vout, error code, consensus code, consensus kind and
/// payment delivery as little-endian 32-bit values, the retryable and
/// held-asset-lock flags, the held lock's raw outpoint (zeros when there is
/// none), the Platform refusal flag, then the error message as UTF-8.
pub(crate) fn pack_outcome(outcome: &WalletDrainOutcomeFFI, error: &OutcomeError) -> Vec<u8> {
    let mut packed = Vec::with_capacity(OUTCOME_HEADER_LEN + error.message.len());
    packed.push(outcome.state);
    packed.push(u8::from(outcome.has_out_point));
    packed.extend_from_slice(&outcome.out_point.txid);
    packed.extend_from_slice(&outcome.out_point.vout.to_le_bytes());
    packed.extend_from_slice(&error.code.to_le_bytes());
    packed.extend_from_slice(&error.consensus_code.to_le_bytes());
    packed.extend_from_slice(&error.consensus_kind.to_le_bytes());
    packed.extend_from_slice(&error.payment_delivery.to_le_bytes());
    packed.push(u8::from(error.retryable));
    packed.push(u8::from(error.held_asset_lock.is_some()));
    packed.extend_from_slice(&error.held_asset_lock.unwrap_or([0; 36]));
    packed.push(u8::from(error.platform_refusal));
    packed.extend_from_slice(error.message.as_bytes());
    packed
}

/// One preview in the layout `WalletDrainPreview.decode` reads. The unsigned
/// 64-bit amounts cross as their two's-complement `long`.
pub(crate) fn pack_preview(preview: &WalletDrainPreviewFFI) -> [jlong; PREVIEW_LEN] {
    [
        jlong::from(preview.status),
        preview.candidate_input_count as jlong,
        preview.candidate_balance_duffs as jlong,
        preview.pool_fee_credits as jlong,
        jlong::from(preview.has_estimated_l1_fee_duffs),
        preview.estimated_l1_fee_duffs as jlong,
        jlong::from(preview.has_estimated_recipient_credits),
        preview.estimated_recipient_credits as jlong,
        jlong::from(preview.has_estimated_lock_duffs),
        preview.estimated_lock_duffs as jlong,
    ]
}

/// Read a required `N`-byte array; throws and returns `None` on JVM null, a
/// JNI error or the wrong length. `field` names the argument in the message.
fn read_fixed<const N: usize>(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Option<[u8; N]> {
    if arr.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} byte[] was null"));
        return None;
    }
    let bytes = match env.convert_byte_array(arr) {
        Ok(bytes) => bytes,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} byte[] was invalid"));
            return None;
        }
    };
    match <[u8; N]>::try_from(bytes.as_slice()) {
        Ok(fixed) => Some(fixed),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("{field} must be {N} bytes, got {}", bytes.len()),
            );
            None
        }
    }
}

fn to_jboolean(value: bool) -> jboolean {
    if value {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// A `Byte`-ranged argument as the `u8` the FFI takes; throws and returns
/// `None` outside `0..=255`. `field` names the argument in the message.
fn read_u8(env: &mut JNIEnv, value: jint, field: &str) -> Option<u8> {
    match u8::try_from(value) {
        Ok(value) => Some(value),
        Err(_) => {
            throw_sdk_exception(env, 1, &format!("{field} must be 0..=255, got {value}"));
            None
        }
    }
}

/// Estimate a pooled drain of `accountIndex` without reserving inputs,
/// deriving addresses or signing: bridges
/// `platform_wallet_manager_shielded_wallet_drain_preview`. Returns the
/// preview as [`PREVIEW_LEN`] longs (see [`pack_preview`]).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_preview(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    account_index: jint,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_fixed::<32>(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut preview = WalletDrainPreviewFFI::default();
        let result = unsafe {
            platform_wallet_manager_shielded_wallet_drain_preview(
                manager_handle as Handle,
                wid.as_ptr(),
                account_index as u32,
                &mut preview,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let Ok(array) = env.new_long_array(PREVIEW_LEN as jint) else {
            return ptr::null_mut();
        };
        if env
            .set_long_array_region(&array, 0, &pack_preview(&preview))
            .is_err()
        {
            return ptr::null_mut();
        }
        array.into_raw()
    })
}

/// Drain the permitted transparent accounts at `accountIndex` into one
/// Orchard recipient under `operationId` (16 bytes, persisted by the caller
/// before this call): bridges
/// `platform_wallet_manager_shielded_fund_from_wallet_drain_v2_with_wait_result`.
///
/// Returns the outcome and the error beside it in one packed array (see
/// [`pack_outcome`]); the two are complementary, so a failed drain is NOT
/// thrown. Throws only for an argument that could not be read, before any
/// Rust wallet code runs. Blocks for the asset-lock proof wait and the
/// Halo 2 proof.
///
/// `waitResultOut` is null, or a `String?[1]` that receives the drain's
/// evidence JSON when the drain succeeded. A failed drain has no evidence:
/// the C call writes none, and the slot stays empty beside the outcome's
/// error.
///
/// V6 takes the minimum Core lock, the minimum recipient payout and the
/// evidence slot, and packs the outcome with the Platform refusal flag. A
/// mismatched library fails at link time before any funds move.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_fundFromWalletDrainV6(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    operation_id: JByteArray,
    account_index: jint,
    recipient_raw43: JByteArray,
    minimum_lock_duffs: jlong,
    minimum_recipient_credits: jlong,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }
        let Ok(minimum_lock_duffs) = u64::try_from(minimum_lock_duffs) else {
            throw_sdk_exception(env, 1, "minimumLockDuffs must be non-negative");
            return ptr::null_mut();
        };
        let Ok(minimum_recipient_credits) = u64::try_from(minimum_recipient_credits) else {
            throw_sdk_exception(env, 1, "minimumRecipientCredits must be non-negative");
            return ptr::null_mut();
        };
        let Some(wid) = read_fixed::<32>(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(operation) = read_fixed::<16>(env, &operation_id, "operationId") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_fixed::<43>(env, &recipient_raw43, "recipientRaw43") else {
            return ptr::null_mut();
        };
        let mut outcome = WalletDrainOutcomeFFI::default();
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_shielded_fund_from_wallet_drain_v2_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                operation.as_ptr(),
                account_index as u32,
                recipient.as_ptr(),
                minimum_lock_duffs,
                minimum_recipient_credits,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut outcome,
                evidence.slot(wanted),
            )
        };
        let packed = pack_outcome(&outcome, &take_outcome_error(result));
        // The drain may already have funded its lock: an outcome the JVM
        // cannot hold is a handback failure, never a bare allocation error.
        let array = paid_byte_array(env, &packed);
        // The C call writes the evidence only for a drain that succeeded, and nothing is put
        // when the outcome could not be handed back (an exception is pending).
        evidence.deliver(env, &wait_result_out);
        array
    })
}

/// Read one operation by its id, including after a restart: bridges
/// `platform_wallet_manager_shielded_wallet_drain_status`. Never touches the
/// network. Throws when the read fails, which is never evidence that nothing
/// was sent; otherwise returns the outcome packed as
/// [`Java_..._fundFromWalletDrainV6`] does, with no error. `V3` names that
/// outcome layout.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_statusV3(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    operation_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wid) = read_fixed::<32>(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(operation) = read_fixed::<16>(env, &operation_id, "operationId") else {
            return ptr::null_mut();
        };
        let mut outcome = WalletDrainOutcomeFFI::default();
        let result = unsafe {
            platform_wallet_manager_shielded_wallet_drain_status(
                manager_handle as Handle,
                wid.as_ptr(),
                operation.as_ptr(),
                &mut outcome,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let packed = pack_outcome(&outcome, &OutcomeError::default());
        env.byte_array_from_slice(&packed)
            .map(|array| array.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Recovery rules ────────────────────────────────────────────────────

/// Whether the host keeps its stored operation id after one status read:
/// bridges `platform_wallet_wallet_drain_marker_decision`. Returns `true`
/// to keep it.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_keepsStoredId(
    mut env: JNIEnv,
    _class: JClass,
    read_succeeded: jboolean,
    reported_state: jint,
    attempt_overlapped_read: jboolean,
) -> jboolean {
    guard(&mut env, JNI_TRUE, |env| {
        // A failed read carries no state; the FFI ignores the byte then.
        let state = if read_succeeded == JNI_FALSE {
            0
        } else {
            match read_u8(env, reported_state, "reportedState") {
                Some(state) => state,
                None => return JNI_TRUE,
            }
        };
        let mut keep = true;
        let result = unsafe {
            platform_wallet_wallet_drain_marker_decision(
                read_succeeded != JNI_FALSE,
                state,
                attempt_overlapped_read != JNI_FALSE,
                &mut keep,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_TRUE;
        }
        to_jboolean(keep)
    })
}

/// What the host offers for a stored operation id: bridges
/// `platform_wallet_wallet_drain_recovery_action`. Returns 0 = in progress,
/// 1 = resume the named outpoint, 2 = check again.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_recoveryAction(
    mut env: JNIEnv,
    _class: JClass,
    attempt_in_flight: jboolean,
    has_read: jboolean,
    read_succeeded: jboolean,
    reported_state: jint,
    read_named_asset_lock: jboolean,
) -> jint {
    const CHECK_AGAIN: jint = 2;
    guard(&mut env, CHECK_AGAIN, |env| {
        let reported = has_read != JNI_FALSE && read_succeeded != JNI_FALSE;
        let state = if reported {
            match read_u8(env, reported_state, "reportedState") {
                Some(state) => state,
                None => return CHECK_AGAIN,
            }
        } else {
            0
        };
        let mut action = CHECK_AGAIN as u8;
        let result = unsafe {
            platform_wallet_wallet_drain_recovery_action(
                attempt_in_flight != JNI_FALSE,
                has_read != JNI_FALSE,
                read_succeeded != JNI_FALSE,
                state,
                read_named_asset_lock != JNI_FALSE,
                &mut action,
            )
        };
        if take_pwffi_error(env, result) {
            return CHECK_AGAIN;
        }
        jint::from(action)
    })
}

/// The state to report for an operation while one of the host's own drain
/// calls for the same id may not have reached the wallet yet: bridges
/// `platform_wallet_wallet_drain_status_during_host_call`. Returns the state
/// in the outcome's encoding (0 not sent, 1 pending, 2 completed).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_statusDuringHostCall(
    mut env: JNIEnv,
    _class: JClass,
    reported_state: jint,
    host_call_active: jboolean,
) -> jint {
    const PENDING: jint = 1;
    guard(&mut env, PENDING, |env| {
        let Some(reported) = read_u8(env, reported_state, "reportedState") else {
            return PENDING;
        };
        let mut state = PENDING as u8;
        let result = unsafe {
            platform_wallet_wallet_drain_status_during_host_call(
                reported,
                host_call_active != JNI_FALSE,
                &mut state,
            )
        };
        if take_pwffi_error(env, result) {
            return PENDING;
        }
        jint::from(state)
    })
}

/// Whether a returned drain attempt needs nothing more, from its outcome's
/// state: bridges `platform_wallet_wallet_drain_attempt_finished`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_attemptFinished(
    mut env: JNIEnv,
    _class: JClass,
    state: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(state) = read_u8(env, state, "state") else {
            return JNI_FALSE;
        };
        let mut finished = false;
        let result = unsafe { platform_wallet_wallet_drain_attempt_finished(state, &mut finished) };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        to_jboolean(finished)
    })
}

/// Whether the host may start a drain after a preview with this status:
/// bridges `platform_wallet_wallet_drain_preview_allows_start`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_previewAllowsStart(
    mut env: JNIEnv,
    _class: JClass,
    preview_status: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(status) = read_u8(env, preview_status, "previewStatus") else {
            return JNI_FALSE;
        };
        let mut allowed = false;
        let result =
            unsafe { platform_wallet_wallet_drain_preview_allows_start(status, &mut allowed) };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        to_jboolean(allowed)
    })
}

/// Whether the host offers to start a new drain on the network with this
/// `Network.ffiValue`: bridges `platform_wallet_wallet_drain_start_offered`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_startOffered(
    mut env: JNIEnv,
    _class: JClass,
    network: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        // `net_from_ord` reads an unknown ordinal as testnet; refuse it here
        // instead, so an ordinal this library does not know is never offered
        // a drain as if it were a test network.
        if !(0..=3).contains(&network) {
            throw_sdk_exception(env, 1, &format!("unknown network ordinal {network}"));
            return JNI_FALSE;
        }
        to_jboolean(platform_wallet_wallet_drain_start_offered(net_from_ord(
            network,
        )))
    })
}

/// Where the host lists a tracked asset lock, as far as drains are
/// concerned: bridges `platform_wallet_wallet_drain_lock_listing`. Returns
/// 0 = not decided here, 1 = hidden, 2 = offered with the resumable locks.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDrainNative_lockListing(
    mut env: JNIEnv,
    _class: JClass,
    funding_type: jint,
    status: jint,
    has_operation_id: jboolean,
    host_holds_stored_id: jboolean,
) -> jint {
    guard(&mut env, 0, |env| {
        let Some(funding_type) = read_u8(env, funding_type, "fundingType") else {
            return 0;
        };
        let Some(status) = read_u8(env, status, "status") else {
            return 0;
        };
        let mut listing = 0u8;
        let result = unsafe {
            platform_wallet_wallet_drain_lock_listing(
                funding_type,
                status,
                has_operation_id != JNI_FALSE,
                host_holds_stored_id != JNI_FALSE,
                &mut listing,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        jint::from(listing)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_wallet_ffi::error::PlatformWalletFFIPaymentDelivery;
    use platform_wallet_ffi::OutPointFFI;

    /// The packed outcome is the only place the drain's error and its
    /// outpoint travel together, so its layout is pinned byte for byte:
    /// `WalletDrainOutcome.decode` reads these offsets.
    #[test]
    fn should_pack_an_outcome_with_its_outpoint_and_the_error_beside_it() {
        let outcome = WalletDrainOutcomeFFI {
            state: 1,
            has_out_point: true,
            out_point: OutPointFFI {
                txid: [7; 32],
                vout: 0x0102_0304,
            },
        };
        let error = OutcomeError {
            code: 1020,
            consensus_code: 40_001,
            consensus_kind: 4,
            payment_delivery: 3,
            retryable: true,
            held_asset_lock: Some([9; 36]),
            platform_refusal: true,
            message: "résumé".to_owned(),
        };
        let packed = pack_outcome(&outcome, &error);
        assert_eq!(
            packed.len(),
            OUTCOME_HEADER_LEN + "résumé".len(),
            "the message is UTF-8 bytes, not characters"
        );
        assert_eq!(packed[0], 1);
        assert_eq!(packed[1], 1);
        assert_eq!(&packed[2..34], &[7; 32]);
        assert_eq!(&packed[34..38], &[4, 3, 2, 1]);
        assert_eq!(&packed[38..42], &1020i32.to_le_bytes());
        assert_eq!(&packed[42..46], &40_001u32.to_le_bytes());
        assert_eq!(&packed[46..50], &4i32.to_le_bytes());
        assert_eq!(&packed[50..54], &3i32.to_le_bytes());
        assert_eq!(packed[54], 1, "retryable");
        assert_eq!(packed[55], 1, "has a held asset lock");
        assert_eq!(&packed[56..92], &[9; 36]);
        assert_eq!(packed[92], 1, "Platform's refusal");
        assert_eq!(&packed[93..], "résumé".as_bytes());
    }

    #[test]
    fn should_pack_a_successful_outcome_as_the_bare_header() {
        let packed = pack_outcome(&WalletDrainOutcomeFFI::default(), &OutcomeError::default());
        assert_eq!(packed.len(), OUTCOME_HEADER_LEN);
        assert_eq!(packed[0], 1, "the default outcome is pending");
        assert_eq!(packed[1], 0);
        assert!(packed[2..].iter().all(|byte| *byte == 0));
    }

    /// A failed result's code is shifted into the platform-wallet range
    /// Kotlin decodes, exactly as a thrown exception's would be.
    #[test]
    fn should_shift_a_failed_result_code_like_a_thrown_exception() {
        let result = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            "unresolved",
        );
        let error = take_outcome_error(result);
        assert_eq!(
            error.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed as i32
                + PWFFI_CODE_OFFSET
        );
        assert_eq!(error.message, "unresolved");
        assert_eq!(error.consensus_code, 0);
        assert_eq!(
            error.payment_delivery,
            PlatformWalletFFIPaymentDelivery::Unknown as i32
        );
        assert!(!error.retryable);
        assert_eq!(error.held_asset_lock, None);
        assert!(!error.platform_refusal);
        assert_eq!(
            take_outcome_error(PlatformWalletFFIResult::ok()),
            OutcomeError::default()
        );
    }

    /// A failed drain keeps the payment class a thrown exception would carry:
    /// its delivery, the wallet's retry and the held lock under `LockHeld`.
    #[test]
    fn should_carry_the_payment_class_of_a_failed_result() {
        let mut result = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "proof wait timed out",
        );
        result.payment_delivery = PlatformWalletFFIPaymentDelivery::LockHeld;
        result.retryable = true;
        result.held_asset_lock = OutPointFFI {
            txid: [5; 32],
            vout: 2,
        };
        let error = take_outcome_error(result);
        assert_eq!(
            error.payment_delivery,
            PlatformWalletFFIPaymentDelivery::LockHeld as i32
        );
        assert!(error.retryable);
        let mut held = [5u8; 36];
        held[32..].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(error.held_asset_lock, Some(held));

        let mut result = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "maybe sent",
        );
        result.payment_delivery = PlatformWalletFFIPaymentDelivery::MaybeSent;
        result.held_asset_lock = OutPointFFI {
            txid: [5; 32],
            vout: 2,
        };
        assert_eq!(
            take_outcome_error(result).held_asset_lock,
            None,
            "only LockHeld names a held lock"
        );
    }

    /// A failed drain carries the result's Platform refusal marker as Rust
    /// set it, beside the consensus code and the class it goes with.
    #[test]
    fn should_carry_the_platform_refusal_marker_of_a_failed_result() {
        let mut result = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "refused",
        );
        result.consensus_code = 40_706;
        result.payment_delivery = PlatformWalletFFIPaymentDelivery::MaybeSent;
        result.platform_refusal = true;
        let error = take_outcome_error(result);
        assert!(error.platform_refusal);
        assert_eq!(error.consensus_code, 40_706);
        let packed = pack_outcome(&WalletDrainOutcomeFFI::default(), &error);
        assert_eq!(packed[OUTCOME_HEADER_LEN - 1], 1);
    }

    #[test]
    fn should_pack_a_preview_with_its_optional_estimates_flagged() {
        let packed = pack_preview(&WalletDrainPreviewFFI {
            status: 2,
            candidate_input_count: 101,
            candidate_balance_duffs: u64::MAX,
            pool_fee_credits: 100_000,
            has_estimated_l1_fee_duffs: false,
            estimated_l1_fee_duffs: 0,
            has_estimated_recipient_credits: true,
            estimated_recipient_credits: 42,
            has_estimated_lock_duffs: true,
            estimated_lock_duffs: 7,
        });
        assert_eq!(packed, [2, 101, -1, 100_000, 0, 0, 1, 42, 1, 7]);
    }
}
