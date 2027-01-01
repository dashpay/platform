//! JNI bridge for shielded-funding support helpers — the Halo 2 prover
//! warm-up / readiness probe and the consensus-pinned shielded fee
//! estimator.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.FundingNative`,
//! driven by `org.dashfoundation.dashsdk.funding.ShieldedProver`.
//!
//! ## What lives here (and what deliberately doesn't)
//!
//! Three support entry points back the shielded funding screens'
//! prover-status indicator and fee preview:
//! - [`platform_wallet_shielded_warm_up_prover`] — build the Halo 2
//!   proving key (~30s, blocks the calling thread; process-global, no
//!   handle).
//! - [`platform_wallet_shielded_prover_is_ready`] — poll whether that
//!   build has finished (UI "preparing prover…" affordance; also
//!   process-global).
//! - [`platform_wallet_shielded_estimate_fee`] — the flat shielded fee in
//!   credits for a transition of a given kind + action count, computed at
//!   the manager's network-tracked platform version (so it takes the
//!   manager `Handle`, unlike the two prover probes).
//!
//! The heavy shielded funding transitions themselves — the shielded
//! fund-from-asset-lock (+ its resume-by-outpoint variant) and the
//! shielded seed-pool batch builder — are bridged below, as are the three
//! **outgoing** shielded spends (transfer / unshield / withdraw, transition
//! types 16/17/19). They are all **manager-handle** entry points (they take
//! the manager `Handle` + the 32-byte wallet id, resolving the wallet and
//! its shielded coordinator Rust-side), so their Kotlin wrappers live on
//! `PlatformWalletManager` rather than `ManagedPlatformWallet` — matching
//! the Swift `PlatformWalletManager.shieldedFundFromAssetLock` /
//! `seedShieldedPoolNotes` / `shieldedTransfer` / `shieldedUnshield` /
//! `shieldedWithdraw` shapes. No orchestration crosses the JNI
//! boundary: each is a single FFI call whose result carries only a status
//! code (the Orchard note arrives on the next shielded sync pass, not
//! synchronously). The seed-pool builder also drives an optional progress
//! callback bridged to a Kotlin `SeedPoolProgressBridge`.
//!
//! The whole module compiles only under the `shielded` cargo feature (on
//! by default), matching `platform-wallet-ffi`'s gate on `shielded_send`.

#![allow(clippy::missing_safety_doc)]
#![cfg(feature = "shielded")]

use crate::decision_proposals::read_fixed_bytes;
use crate::pubkey_rows::decode_registration_pubkeys_blob;
use crate::support::{
    guard, paid_byte_array, read_jcstring, take_pwffi_error, throw_sdk_exception, JCStringError,
    JStringError, JVM,
};
use crate::wait_result::{wanted_into, WaitResultOut};
use crate::wallet_manager::asset_lock_built_trampoline;
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jobjectArray, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_registration_with_signer::IdentityPubkeyFFI;
use platform_wallet_ffi::platform_wallet_string_free;
use platform_wallet_ffi::received_shielded_payments::{
    platform_wallet_manager_received_shielded_payments,
    platform_wallet_received_shielded_payments_free, PaidShieldedAddressFFI,
    ReceivedShieldedPaymentFFI, ReceivedShieldedPaymentsFFI,
};
use platform_wallet_ffi::shielded_activity::platform_wallet_shielded_memo_text;
use platform_wallet_ffi::shielded_tip::{
    platform_wallet_manager_review_shielded_tip,
    platform_wallet_manager_send_shielded_tip_with_plan,
    platform_wallet_manager_send_shielded_tip_with_wait_result,
    platform_wallet_manager_shielded_identity_balance, platform_wallet_parse_shielded_tip_amount,
    ShieldedIdentityBalanceFFI, ShieldedIdentityBalanceStateFFI, ShieldedTipRecipientChangeFFI,
    ShieldedTipReviewFFI,
};
use std::ffi::CStr;
use std::os::raw::{c_char, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};

/// Build the Halo 2 proving key so the first shielded transition doesn't
/// pay the ~30s cost inline, and return once it is built: it blocks the
/// calling thread for the whole build. Idempotent and process-global — safe
/// to call at app start and on every entry to a shielded screen.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_warmUpProver(
    mut env: JNIEnv,
    _class: JClass,
) {
    guard(&mut env, (), |_env| unsafe {
        platform_wallet_ffi::platform_wallet_shielded_warm_up_prover();
    })
}

/// Whether the Halo 2 proving key is already built. `false` doesn't block
/// shielded sends — it just means the next one pays the build cost — so
/// the funding screens use it purely as a "preparing prover…" indicator.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_proverIsReady(
    mut env: JNIEnv,
    _class: JClass,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |_env| {
        let ready = unsafe { platform_wallet_ffi::platform_wallet_shielded_prover_is_ready() };
        if ready {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// The flat shielded fee in credits for a transition of the given `kind`
/// (`0` = ShieldedTransfer/Shield, `1` = Unshield, `2` = ShieldedWithdrawal,
/// `3` = ShieldFromIdentity: the compute-only floor, no storage component,
/// `4` = IdentityTopUpFromShieldedPool: base + the flat identity-balance
/// write cost, `5` = TokenPurchaseFromShieldedPool: the fee a purchase paid
/// from the notes adds on top of the price) and Orchard action `count` (a single-note spend with change is 2
/// actions), computed at `managerHandle`'s network-tracked platform
/// version — the same version the shielded builders carve fees with. No
/// network round-trip. Throws on an unknown kind, an invalid manager
/// handle, or a fee-formula overflow.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_estimateShieldedFee(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    kind: jint,
    num_actions: jint,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        if kind < 0 || kind > u8::MAX as jint {
            throw_sdk_exception(env, 1, &format!("invalid shielded fee kind {kind}"));
            return 0;
        }
        let mut out_fee: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_shielded_estimate_fee(
                manager_handle as Handle,
                kind as u8,
                num_actions.max(0) as usize,
                &mut out_fee as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        out_fee as i64
    })
}

// ── Shielded funding submits ──────────────────────────────────────────
//
// These are manager-handle entry points (see the module doc). Each is a
// single blocking FFI call — the Orchard note arrives on the next shielded
// sync pass, so there is no changeset / balance payload to marshal back;
// success is just `PlatformWalletFFIResult::ok()`.

/// Read a required 32-byte id from a Java `byte[]`; throws + returns None on
/// the wrong length or a JNI error. `field` names the argument for the message.
fn read_id32(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Option<[u8; 32]> {
    if arr.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} byte[] was null"));
        return None;
    }
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} byte[] was invalid"));
            return None;
        }
    };
    if bytes.len() != 32 {
        throw_sdk_exception(
            env,
            1,
            &format!("{field} must be 32 bytes, got {}", bytes.len()),
        );
        return None;
    }
    let mut id = [0u8; 32];
    id.copy_from_slice(&bytes);
    Some(id)
}

/// Read a required 43-byte raw Orchard recipient address from a Java
/// `byte[]` (11-byte diversifier + 32-byte pk_d); throws + returns None on
/// the wrong length / a JNI error.
fn read_recipient43(env: &mut JNIEnv, arr: &JByteArray) -> Option<[u8; 43]> {
    if arr.is_null() {
        throw_sdk_exception(env, 1, "recipientRaw43 byte[] was null");
        return None;
    }
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "recipientRaw43 byte[] was invalid");
            return None;
        }
    };
    if bytes.len() != 43 {
        throw_sdk_exception(
            env,
            1,
            &format!("recipientRaw43 must be 43 bytes, got {}", bytes.len()),
        );
        return None;
    }
    let mut out = [0u8; 43];
    out.copy_from_slice(&bytes);
    Some(out)
}

/// Read an OPTIONAL byte array (e.g. the surplus platform address's storage
/// bytes).
/// JVM null → `Ok(None)`. Returns `Err(())` (after throwing) on a JNI error.
fn read_opt_bytes(env: &mut JNIEnv, arr: &JByteArray) -> Result<Option<Vec<u8>>, ()> {
    if arr.is_null() {
        return Ok(None);
    }
    match env.convert_byte_array(arr) {
        Ok(b) => Ok(Some(b)),
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "surplusOutput byte[] was invalid");
            Err(())
        }
    }
}

/// Read a REQUIRED Java `String` into an owned `CString`; throws + returns
/// None on JVM null, a JNI read error, an empty string, or an interior NUL.
/// `field` names the argument in the thrown message. Local sibling of
/// `wallet_manager::read_cstring_required` (that helper is module-private).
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

/// Read an OPTIONAL Java `String` into `Option<CString>`. JVM null (or an
/// empty string) → `Ok(None)` — the FFI treats a null memo pointer as "no
/// memo", and Rust's `encode_memo_text` maps an empty string to the same
/// all-zero memo anyway, so both normalize to null here. Returns `Err(())`
/// (after throwing) on a JNI read error or an interior NUL, so a memo the
/// caller supplied is never silently dropped from a paid send.
fn read_cstring_opt(
    env: &mut JNIEnv,
    s: &JString,
    field: &str,
) -> Result<Option<std::ffi::CString>, ()> {
    if s.is_null() {
        return Ok(None);
    }
    let owned = match read_jcstring(env, s) {
        Ok(c) => c,
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} contained an interior NUL"));
            return Err(());
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            return Err(());
        }
    };
    Ok((!owned.is_empty()).then_some(owned))
}

/// The default Orchard payment address for `account` on the wallet's bound
/// shielded sub-wallet — bridges `platform_wallet_manager_shielded_default_address`.
/// Returns the 43 raw bytes (11-byte diversifier + 32-byte pk_d) as a
/// `byte[]`, or null when the wallet has no bound shielded sub-wallet /
/// `account` isn't bound. The natural "shield to self" default recipient for
/// [`Java_..._shieldedFundFromAssetLockV2`] (← Swift `shieldedDefaultAddress`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedDefaultAddress(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    account: jint,
) -> jni::sys::jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject a negative account index at the boundary — it would
        // otherwise bit-cast to a huge u32 on the FFI call.
        if account < 0 {
            throw_sdk_exception(env, 1, "account must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut out_bytes = [0u8; 43];
        let mut present = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_default_address(
                manager_handle as Handle,
                wid.as_ptr(),
                account as u32,
                out_bytes.as_mut_ptr(),
                &mut present as *mut bool,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if !present {
            return ptr::null_mut();
        }
        env.byte_array_from_slice(&out_bytes)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fund the wallet's shielded (Orchard) pool from a fresh Core L1 asset lock
/// built from the wallet's balance — bridges
/// `platform_wallet_manager_shielded_fund_from_asset_lock_with_wait_result`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedFundFromAssetLock`:
/// the manager resolves the wallet + shielded coordinator from `walletId`
/// Rust-side, builds the asset lock funding `amountDuffs` from
/// `fundingAccountIndex`, and shields a single real note to `recipientRaw43`
/// (43-byte raw Orchard address). `coreSignerHandle` is the manager's
/// `MnemonicResolverHandle` (asset-lock outer ST signature); `surplusOutput`
/// is the optional remainder platform address as its storage bytes (21 or
/// 33 bytes; null = none), passed with its length and decoded by the FFI. The
/// ~30s Halo 2 proof runs inside the call. Returns the write's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise.
///
/// `on_asset_lock_built` is a Kotlin `AssetLockBuiltBridge` (or null). Rust
/// calls its `onAssetLockBuilt(byte[36])` at most once, as soon as the lock
/// is built, before its row is stored or it is broadcast, on the SDK's
/// runtime worker thread (the trampoline attaches it as a daemon and clears
/// any exception). It is held as a `GlobalRef` until the call returns.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedFundFromAssetLockV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    funding_account_index: jint,
    amount_duffs: jlong,
    recipient_raw43: JByteArray,
    surplus_output: JByteArray,
    core_signer_handle: jlong,
    on_asset_lock_built: JObject,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject sign errors at the boundary: negatives would otherwise
        // bit-cast to huge unsigned values (and a clamped 0 amount would
        // build a meaningless 0-duff asset lock).
        if amount_duffs <= 0 {
            throw_sdk_exception(env, 1, "amountDuffs must be positive");
            return ptr::null_mut();
        }
        if funding_account_index < 0 {
            throw_sdk_exception(env, 1, "fundingAccountIndex must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_recipient43(env, &recipient_raw43) else {
            return ptr::null_mut();
        };
        let surplus = match read_opt_bytes(env, &surplus_output) {
            Ok(v) => v,
            Err(()) => return ptr::null_mut(),
        };
        let (surplus_ptr, surplus_len) = surplus
            .as_ref()
            .map_or((ptr::null(), 0usize), |v| (v.as_ptr(), v.len()));
        // Boxed so the trampoline gets a stable `*const GlobalRef`, alive
        // until the blocking call below has returned.
        let built_global: Option<Box<GlobalRef>> = if on_asset_lock_built.is_null() {
            None
        } else {
            // `NewGlobalRef` reports a failed allocation as a null reference,
            // not as an error: refuse it before anything is built.
            match env.new_global_ref(&on_asset_lock_built) {
                Ok(global) if !global.as_obj().is_null() => Some(Box::new(global)),
                _ => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 99, "NewGlobalRef(asset-lock-built bridge) failed");
                    return ptr::null_mut();
                }
            }
        };
        let (built_fn, built_ctx): (platform_wallet_ffi::AssetLockBuiltFn, *mut c_void) =
            match built_global.as_ref() {
                Some(global) => (
                    Some(asset_lock_built_trampoline),
                    global.as_ref() as *const GlobalRef as *mut c_void,
                ),
                None => (None, ptr::null_mut()),
            };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_fund_from_asset_lock_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                funding_account_index as u32,
                amount_duffs as u64,
                // No fee ceiling: Kotlin hosts do not pass one.
                u64::MAX,
                recipient.as_ptr(),
                surplus_ptr,
                surplus_len,
                core_signer_handle as *mut MnemonicResolverHandle,
                built_fn,
                built_ctx,
                evidence.slot(want_wait_result),
            )
        };
        drop(built_global);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

/// Fund the shielded pool by DRAINING the wallet's CoinJoin account
/// (`m/9'/coinType'/4'/accountIndex'`) into a single asset lock — bridges
/// `platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedFundFromCoinJoinDrain`.
/// Sibling of [`Java_..._shieldedFundFromAssetLockV2`] with drain funding, so
/// it differs in exactly two ways:
///
/// 1. **No amount** — every final mixed-coin UTXO is consumed and the lock
///    value is `Σ inputs − L1 fee`, computed Rust-side. The mixed coins never
///    hop through a transparent BIP44 address, which is what makes this the
///    CoinJoin → Shielded migration path rather than a normal shield.
/// 2. **No surplus output** — the single-recipient remainder flow pins the
///    consensus surplus to zero, so the parameter is omitted rather than
///    plumbed as null.
///
/// `coinJoinAccountIndex` selects the CoinJoin account to drain (0 for every
/// current wallet); `recipientRaw43` is the 43-byte raw Orchard address;
/// `coreSignerHandle` is the manager's `MnemonicResolverHandle`. The Rust
/// preflight rejects a drain whose balance could not clear the Type 18 pool
/// fee, so an unrecoverable dust lock is never broadcast, and a stuck lock
/// resumes through the same `shieldedResumeFundFromAssetLockV2` entry point as a
/// BIP44-funded one. The ~30s Halo 2 proof runs inside the call; nothing is
/// returned on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedFundFromCoinJoinDrain(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    coin_join_account_index: jint,
    recipient_raw43: JByteArray,
    core_signer_handle: jlong,
) {
    guard(&mut env, (), |env| {
        // Reject a negative index at the boundary — it would otherwise
        // bit-cast to a huge u32 on the FFI call.
        if coin_join_account_index < 0 {
            throw_sdk_exception(env, 1, "coinJoinAccountIndex must be non-negative");
            return;
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return;
        };
        let Some(recipient) = read_recipient43(env, &recipient_raw43) else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain(
                manager_handle as Handle,
                wid.as_ptr(),
                coin_join_account_index as u32,
                recipient.as_ptr(),
                core_signer_handle as *mut MnemonicResolverHandle,
                // Kotlin hosts do not take the callback.
                None,
                std::ptr::null_mut(),
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Resume a shielded fund-from-asset-lock from an already-tracked lock by
/// outpoint — bridges
/// `platform_wallet_manager_shielded_resume_fund_from_asset_lock_with_wait_result`.
/// Sibling of [`Java_..._shieldedFundFromAssetLockV2`]: instead of a fresh
/// amount, it picks up the lock at `(outPointTxid, outPointVout)` and drives
/// the remaining stages. `outPointTxid` is the 32-byte raw txid (little-endian
/// wire order). Returns the write's evidence JSON when `wantWaitResult` is set
/// and the wallet wrote it, null otherwise.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedResumeFundFromAssetLockV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    out_point_txid: JByteArray,
    out_point_vout: jint,
    recipient_raw43: JByteArray,
    surplus_output: JByteArray,
    core_signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject a negative vout at the boundary — it would otherwise
        // bit-cast to a huge u32 on the FFI call.
        if out_point_vout < 0 {
            throw_sdk_exception(env, 1, "outPointVout must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(txid) = read_id32(env, &out_point_txid, "outPointTxid") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_recipient43(env, &recipient_raw43) else {
            return ptr::null_mut();
        };
        let surplus = match read_opt_bytes(env, &surplus_output) {
            Ok(v) => v,
            Err(()) => return ptr::null_mut(),
        };
        let (surplus_ptr, surplus_len) = surplus
            .as_ref()
            .map_or((ptr::null(), 0usize), |v| (v.as_ptr(), v.len()));
        let out_point = platform_wallet_ffi::OutPointFFI {
            txid,
            vout: out_point_vout as u32,
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_resume_fund_from_asset_lock_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                &out_point as *const platform_wallet_ffi::OutPointFFI,
                recipient.as_ptr(),
                surplus_ptr,
                surplus_len,
                core_signer_handle as *mut MnemonicResolverHandle,
                evidence.slot(want_wait_result),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

/// Bridge the shielded seed-pool progress C callback into a Kotlin
/// `SeedPoolProgressBridge.onProgress(long,long,long,long)`. `context` is a
/// live [`GlobalRef`] to the bridge object (or null when no progress
/// listener was supplied). Fires on the blocking call's worker thread, so it
/// attaches the thread as a daemon and swallows panics — fire-and-forget,
/// like the event trampolines in `events.rs`.
///
/// # Safety
/// `context`, when non-null, must be a live `GlobalRef` pointer for the
/// duration of the seed-pool call.
unsafe extern "C" fn seed_pool_progress_trampoline(
    context: *mut c_void,
    batch_index: u64,
    batches_total_estimate: u64,
    pool_notes_now: u64,
    target: u64,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() {
            return;
        }
        let Some(vm) = JVM.get() else { return };
        let Ok(mut env) = vm.attach_current_thread_as_daemon() else {
            return;
        };
        // SAFETY: `context` is a live GlobalRef pinned for the call duration.
        let bridge = &*(context as *const GlobalRef);
        let call = env.with_local_frame(8, |env| -> Result<(), jni::errors::Error> {
            env.call_method(
                bridge.as_obj(),
                "onProgress",
                "(JJJJ)V",
                &[
                    jni::objects::JValue::Long(batch_index as i64),
                    jni::objects::JValue::Long(batches_total_estimate as i64),
                    jni::objects::JValue::Long(pool_notes_now as i64),
                    jni::objects::JValue::Long(target as i64),
                ],
            )?;
            Ok(())
        });
        if call.is_err() {
            let _ = env.exception_clear();
        }
    }));
}

/// Seed the wallet's shielded (Orchard) note pool with real + zero-value
/// filler notes in batches — bridges
/// `platform_wallet_manager_shielded_seed_pool_notes_with_wait_result`.
///
/// Mirrors Swift's `PlatformWalletManager.seedShieldedPoolNotes`: the manager
/// resolves the wallet + coordinator from `walletId`, builds notes toward
/// `targetTotalNotes` on shielded `account` (funded from
/// `fundingAccountIndex`), running one ~30s Halo 2 proof per batch serially.
/// `coreSignerHandle` is the manager's `MnemonicResolverHandle`.
/// `progressBridge` is an optional Kotlin `SeedPoolProgressBridge` (null =
/// no progress); it is held as a local `GlobalRef` for the (blocking) call
/// duration and released before returning. Returns the run's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise: one
/// `shield_from_asset_lock` step per batch, in the order the batches were
/// sent, and `{"steps": []}` for a run that found the pool at its target.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedSeedPoolNotesV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    account: jint,
    target_total_notes: jlong,
    funding_account_index: jint,
    core_signer_handle: jlong,
    progress_bridge: JObject,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject sign errors at the boundary: negatives would otherwise
        // bit-cast to huge unsigned values. A target of 0 is legal (the
        // Rust side treats an already-met target as a no-op success).
        if account < 0 {
            throw_sdk_exception(env, 1, "account must be non-negative");
            return ptr::null_mut();
        }
        if target_total_notes < 0 {
            throw_sdk_exception(env, 1, "targetTotalNotes must be non-negative");
            return ptr::null_mut();
        }
        if funding_account_index < 0 {
            throw_sdk_exception(env, 1, "fundingAccountIndex must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };

        // Hold the optional progress bridge as a GlobalRef for the call
        // duration; box it so the trampoline gets a stable `*const GlobalRef`.
        let progress_global: Option<Box<GlobalRef>> = if progress_bridge.is_null() {
            None
        } else {
            match env.new_global_ref(&progress_bridge) {
                Ok(g) => Some(Box::new(g)),
                Err(_) => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 99, "NewGlobalRef(seed-pool progress bridge) failed");
                    return ptr::null_mut();
                }
            }
        };
        let (progress_fn, progress_ctx): (
            Option<unsafe extern "C" fn(*mut c_void, u64, u64, u64, u64)>,
            *mut c_void,
        ) = match progress_global.as_ref() {
            Some(g) => (
                Some(seed_pool_progress_trampoline),
                g.as_ref() as *const GlobalRef as *mut c_void,
            ),
            None => (None, ptr::null_mut()),
        };

        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_seed_pool_notes_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                account as u32,
                target_total_notes as u64,
                funding_account_index as u32,
                core_signer_handle as *mut MnemonicResolverHandle,
                progress_fn,
                progress_ctx,
                evidence.slot(want_wait_result),
            )
        };
        // `progress_global` (and the boxed GlobalRef the trampoline
        // dereferenced) stays alive through the blocking call above; it is
        // dropped here, after the FFI can no longer fire the callback.
        drop(progress_global);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

// ── Shielded outgoing spends (types 16/17/19) ─────────────────────────
//
// Manager-handle entry points like the funding submits above. Each spend
// signs with the bound shielded sub-wallet's own Orchard
// `SpendAuthorizingKey` (cached by `platform_wallet_manager_bind_shielded`),
// so — unlike the shield / fund paths — NO host signer or mnemonic-resolver
// handle crosses the boundary; the host only supplies recipient + amount.
// Each is a single blocking FFI call that runs the ~30s Halo 2 proof on a
// Rust worker thread and returns only a status code. Errors surface through
// `take_pwffi_error`'s offset codes and map to the dedicated
// `DashSdkError.PlatformWallet` types on the Kotlin side; whether one may be
// retried is the result's payment class and `retryable` flag, which
// `take_pwffi_error` carries across, never the code.

/// Shield from Platform balance (Type 15) — bridges
/// `platform_wallet_manager_shielded_shield`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedShield`
/// (`PlatformWalletManagerShieldedSync.swift`): spends `amount` credits
/// (1 DASH = 1e11) from the wallet's `payment_account` Platform-Payment
/// addresses (auto-selected in lexicographic Platform-address order) into the
/// wallet's own bound shielded pool (`shielded_account`). Unlike the
/// transfer/unshield/withdraw spends — which move notes already inside the
/// pool and need no host signer — the shield spends the *transparent*
/// Platform-address side, so it takes the Keystore address signer
/// (`signer_address_handle` = `mgr.signerHandle`, a `*const SignerHandle`
/// / `VTableSigner` callback variant), NOT a `MnemonicResolverHandle`. The
/// ~30s Halo 2 proof runs inside the call; nothing is returned on success.
/// Rust always shields to this wallet's own default Orchard address, so
/// there is no recipient parameter (self-shield only).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedShield(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    shielded_account: jint,
    payment_account: jint,
    amount: jlong,
    signer_address_handle: jlong,
) {
    guard(&mut env, (), |env| {
        // Reject sign errors at the boundary: negatives would otherwise
        // bit-cast to huge unsigned values (never clamp).
        if amount <= 0 {
            throw_sdk_exception(env, 1, "amount must be positive");
            return;
        }
        if shielded_account < 0 {
            throw_sdk_exception(env, 1, "shieldedAccount must be non-negative");
            return;
        }
        if payment_account < 0 {
            throw_sdk_exception(env, 1, "paymentAccount must be non-negative");
            return;
        }
        if signer_address_handle == 0 {
            throw_sdk_exception(env, 1, "signerAddressHandle must be non-null");
            return;
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_shield(
                manager_handle as Handle,
                wid.as_ptr(),
                shielded_account as u32,
                payment_account as u32,
                amount as u64,
                signer_address_handle as *const SignerHandle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Shield from Platform balance to a third-party Orchard address (Type 15)
/// — bridges `platform_wallet_manager_shielded_shield_to_recipient`. See
/// Kotlin's `PlatformWalletManager.shieldedShieldToRecipient` for the
/// contract.
///
/// `memo_text` null or empty maps to a null pointer (no memo); the FFI owns
/// the memo rules. The caller retains ownership of `signer_address_handle`.
/// Blocks for the ~30s Halo 2 proof; nothing is returned on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedShieldToRecipient(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    shielded_account: jint,
    payment_account: jint,
    recipient_raw43: JByteArray,
    amount: jlong,
    memo_text: JString,
    signer_address_handle: jlong,
) {
    guard(&mut env, (), |env| {
        // Reject sign errors at the boundary: negatives would otherwise
        // bit-cast to huge unsigned values (never clamp).
        if amount < 0 {
            throw_sdk_exception(env, 1, "amount must be non-negative");
            return;
        }
        if shielded_account < 0 {
            throw_sdk_exception(env, 1, "shieldedAccount must be non-negative");
            return;
        }
        if payment_account < 0 {
            throw_sdk_exception(env, 1, "paymentAccount must be non-negative");
            return;
        }
        if signer_address_handle == 0 {
            throw_sdk_exception(env, 1, "signerAddressHandle must be non-null");
            return;
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return;
        };
        let Some(recipient) = read_recipient43(env, &recipient_raw43) else {
            return;
        };
        // null / empty memo → null pointer (no memo). The CString owns the
        // bytes through the blocking FFI call below.
        let memo = match read_cstring_opt(env, &memo_text, "memoText") {
            Ok(m) => m,
            Err(()) => return,
        };
        let memo_ptr = memo.as_ref().map_or(ptr::null(), |c| c.as_ptr());
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_shield_to_recipient(
                manager_handle as Handle,
                wid.as_ptr(),
                shielded_account as u32,
                payment_account as u32,
                recipient.as_ptr(),
                amount as u64,
                memo_ptr,
                signer_address_handle as *const SignerHandle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Shield from a Platform IDENTITY's balance, Type 21 (bridges
/// `platform_wallet_manager_shielded_shield_from_identity_with_wait_result`).
///
/// Sibling of [`Java_..._shieldedShield`] with the identity, rather than the
/// transparent Platform-Payment addresses, as the funding side: `amount`
/// credits move straight out of `identity_id`'s balance into this wallet's
/// own bound shielded pool (`shielded_account`), and the identity is debited
/// `amount` + the metered fee + the shielded compute fee. The identity must
/// be managed by this wallet. Self-shield only (Rust always targets the
/// account's own default Orchard address), so there is no recipient
/// parameter.
///
/// `signer_identity_handle` is the Keystore identity signer
/// (`mgr.signerHandle`, a `*const SignerHandle` / `VTableSigner` callback
/// variant): the SAME handle credit transfers sign with, since the
/// transition is authorized by the identity's TRANSFER key. The caller
/// retains ownership.
///
/// Blocks for the ~30s Halo 2 proof; returns the funding identity's credit
/// balance from the verified snapshot (or a newer one the wallet already
/// knows), not a receipt for this debit. The shielded scan confirms the
/// outgoing activity when it observes the note commitments.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedShieldFromIdentity(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    shielded_account: jint,
    identity_id: JByteArray,
    amount: jlong,
    signer_identity_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };
        // Reject sign errors at the boundary: negatives would otherwise
        // bit-cast to huge unsigned values (never clamp).
        if amount <= 0 {
            throw_sdk_exception(env, 1, "amount must be positive");
            return 0;
        }
        if shielded_account < 0 {
            throw_sdk_exception(env, 1, "shieldedAccount must be non-negative");
            return 0;
        }
        if signer_identity_handle == 0 {
            throw_sdk_exception(env, 1, "signerIdentityHandle must be non-null");
            return 0;
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return 0;
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        let mut out_balance: u64 = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_shield_from_identity_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                shielded_account as u32,
                id.as_ptr(),
                amount as u64,
                signer_identity_handle as *const SignerHandle,
                &mut out_balance as *mut u64,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        evidence.deliver(env, &wait_result_out);
        out_balance as i64
    })
}

/// Shield from a Platform IDENTITY's balance to a third-party Orchard address,
/// Type 21 (bridges `platform_wallet_manager_shielded_shield_from_identity_to_recipient`).
/// See Kotlin's `PlatformWalletManager.shieldedShieldFromIdentityToRecipient`
/// for the contract.
///
/// Only marshals: sign checks before the unsigned casts, the fixed-size id and
/// recipient arrays, and the memo string. A zero amount, the memo rules and the
/// own-address rejection belong to the FFI and the wallet. `memo_text` null or
/// empty maps to a null pointer (no memo). The caller retains ownership of
/// `signer_identity_handle`. Blocks for the ~30s Halo 2 proof; returns the
/// funding identity's credit balance from the verified snapshot (or a newer
/// one the wallet already knows), not a receipt for this debit.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedShieldFromIdentityToRecipient(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    shielded_account: jint,
    identity_id: JByteArray,
    recipient_raw43: JByteArray,
    amount: jlong,
    memo_text: JString,
    signer_identity_handle: jlong,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        // Reject sign errors at the boundary: negatives would otherwise
        // bit-cast to huge unsigned values (never clamp).
        if amount < 0 {
            throw_sdk_exception(env, 1, "amount must be non-negative");
            return 0;
        }
        if shielded_account < 0 {
            throw_sdk_exception(env, 1, "shieldedAccount must be non-negative");
            return 0;
        }
        if signer_identity_handle == 0 {
            throw_sdk_exception(env, 1, "signerIdentityHandle must be non-null");
            return 0;
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return 0;
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        let Some(recipient) = read_recipient43(env, &recipient_raw43) else {
            return 0;
        };
        // null / empty memo → null pointer (no memo). The CString owns the
        // bytes through the blocking FFI call below.
        let memo = match read_cstring_opt(env, &memo_text, "memoText") {
            Ok(m) => m,
            Err(()) => return 0,
        };
        let memo_ptr = memo.as_ref().map_or(ptr::null(), |c| c.as_ptr());
        let mut out_balance: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_shield_from_identity_to_recipient(
                manager_handle as Handle,
                wid.as_ptr(),
                shielded_account as u32,
                id.as_ptr(),
                recipient.as_ptr(),
                amount as u64,
                memo_ptr,
                signer_identity_handle as *const SignerHandle,
                &mut out_balance as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        out_balance as i64
    })
}

/// List recovery records, freeing the C allocation before JVM object creation.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedIdentityDebitRecoveryRecords(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jobjectArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut records = ptr::null_mut();
        let mut count = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_identity_debit_recovery_records(
                manager_handle as Handle,
                wid.as_ptr(),
                &mut records,
                &mut count,
            )
        };
        let owned = if records.is_null() {
            Vec::new()
        } else {
            let owned = unsafe { std::slice::from_raw_parts(records, count).to_vec() };
            unsafe {
                platform_wallet_ffi::platform_wallet_shielded_identity_debit_recovery_records_free(
                    records, count,
                );
            }
            owned
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let Ok(length) = jint::try_from(owned.len()) else {
            throw_sdk_exception(env, 1, "Too many identity debit recovery records");
            return ptr::null_mut();
        };
        let class = "org/dashfoundation/dashsdk/ffi/ShieldedIdentityDebitRecoveryData";
        let Ok(array) = env.new_object_array(length, class, JObject::null()) else {
            return ptr::null_mut();
        };
        for (index, record) in owned.into_iter().enumerate() {
            let result: jni::errors::Result<()> = env.with_local_frame(8, |env| {
                let activity = JObject::from(env.byte_array_from_slice(&record.activity_id)?);
                let identity = if record.has_identity_id {
                    JObject::from(env.byte_array_from_slice(&record.identity_id)?)
                } else {
                    JObject::null()
                };
                let row = env.new_object(
                    class,
                    "(I[B[BZJZJI)V",
                    &[
                        JValue::Int(record.account_index as jint),
                        JValue::Object(&activity),
                        JValue::Object(&identity),
                        JValue::Bool(record.has_nonce as jboolean),
                        JValue::Long(record.nonce as jlong),
                        JValue::Bool(record.has_amount as jboolean),
                        JValue::Long(record.amount as jlong),
                        JValue::Int(record.status as jint),
                    ],
                )?;
                env.set_object_array_element(&array, index as jint, row)
            });
            if result.is_err() {
                return ptr::null_mut();
            }
        }
        array.into_raw()
    })
}

/// What holds a wallet's shielded transfers, freeing the C allocation before JVM
/// object creation. The wallet owns the rule; this only carries its answer.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedTransferHold(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jni::sys::jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut transfers = ptr::null_mut();
        let mut count = 0;
        let mut unreadable = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_transfer_hold(
                manager_handle as Handle,
                wid.as_ptr(),
                &mut transfers,
                &mut count,
                &mut unreadable,
            )
        };
        let owned = if transfers.is_null() {
            Vec::new()
        } else {
            let owned = unsafe { std::slice::from_raw_parts(transfers, count).to_vec() };
            unsafe {
                platform_wallet_ffi::platform_wallet_shielded_transfer_hold_free(transfers, count);
            }
            owned
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let Ok(length) = jint::try_from(owned.len()) else {
            throw_sdk_exception(env, 1, "Too many unresolved shielded transfers");
            return ptr::null_mut();
        };
        let class = "org/dashfoundation/dashsdk/ffi/ShieldedUnresolvedTransferData";
        let Ok(array) = env.new_object_array(length, class, JObject::null()) else {
            return ptr::null_mut();
        };
        for (index, transfer) in owned.into_iter().enumerate() {
            let result: jni::errors::Result<()> = env.with_local_frame(8, |env| {
                let activity = JObject::from(env.byte_array_from_slice(&transfer.activity_id)?);
                let recipient = if transfer.has_recipient {
                    JObject::from(env.byte_array_from_slice(&transfer.recipient)?)
                } else {
                    JObject::null()
                };
                let row = env.new_object(
                    class,
                    "(I[B[BZJZJZJI)V",
                    &[
                        JValue::Int(transfer.account_index as jint),
                        JValue::Object(&activity),
                        JValue::Object(&recipient),
                        JValue::Bool(transfer.has_amount as jboolean),
                        JValue::Long(transfer.amount as jlong),
                        JValue::Bool(transfer.has_fee as jboolean),
                        JValue::Long(transfer.fee as jlong),
                        JValue::Bool(transfer.has_started_at_ms as jboolean),
                        JValue::Long(transfer.started_at_ms as jlong),
                        JValue::Int(transfer.rebroadcasts as jint),
                    ],
                )?;
                env.set_object_array_element(&array, index as jint, row)
            });
            if result.is_err() {
                return ptr::null_mut();
            }
        }
        let hold = env.new_object(
            "org/dashfoundation/dashsdk/ffi/ShieldedTransferHoldData",
            "(Z[Lorg/dashfoundation/dashsdk/ffi/ShieldedUnresolvedTransferData;)V",
            &[
                JValue::Bool(unreadable as jboolean),
                JValue::Object(&JObject::from(array)),
            ],
        );
        match hold {
            Ok(hold) => hold.into_raw(),
            Err(_) => ptr::null_mut(),
        }
    })
}

/// The user's release of one shielded transfer's hold. The acknowledgement is
/// forwarded without a default; the wallet owns the rule and what a release does.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_releaseShieldedTransferHold(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    account_index: jint,
    activity_id: JByteArray,
    acknowledge_possible_execution: jboolean,
) {
    guard(&mut env, (), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return;
        };
        let Some(activity) = read_id32(env, &activity_id, "activityId") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_release_shielded_transfer_hold(
                manager_handle as Handle,
                wid.as_ptr(),
                account_index as u32,
                activity.as_ptr(),
                acknowledge_possible_execution != 0,
            )
        };
        take_pwffi_error(env, result);
    })
}

/// The user's release of the hold of saved spends that do not read back. The
/// acknowledgement is forwarded without a default.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_releaseUnreadableShieldedTransferHold(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    acknowledge_possible_execution: jboolean,
) {
    guard(&mut env, (), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_release_unreadable_shielded_transfer_hold(
                manager_handle as Handle,
                wid.as_ptr(),
                acknowledge_possible_execution != 0,
            )
        };
        take_pwffi_error(env, result);
    })
}

/// Explicit acknowledgement is forwarded without a default; the wallet owns
/// validation, durable archival and serialization against new identity debits.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_abandonShieldedIdentityDebit(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    account_index: jint,
    activity_id: JByteArray,
    acknowledge_possible_execution: jboolean,
) {
    guard(&mut env, (), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return;
        };
        let Some(activity) = read_id32(env, &activity_id, "activityId") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_abandon_shielded_identity_debit(
                manager_handle as Handle,
                wid.as_ptr(),
                account_index as u32,
                activity.as_ptr(),
                acknowledge_possible_execution != JNI_FALSE,
            )
        };
        take_pwffi_error(env, result);
    })
}

/// Create an identity funded from the shielded pool, Type 20 (bridges
/// `platform_wallet_manager_shielded_identity_create_from_pool_typed_with_wait_result`).
///
/// Mirrors Swift's `PlatformWalletManager.shieldedIdentityCreateFromPool`:
/// spends a note of the fixed exit `denomination` (credits — a member of the
/// ACTIVE protocol version's on-chain
/// `shielded_identity_create_denominations` set: 0.1 / 0.3 / 0.5 / 1.0 DASH
/// through PV12, 0.03 / 0.1 / 0.25 / 0.5 / 1.0 DASH from PV13; a non-member
/// is rejected at validation) from the wallet's bound Orchard pool
/// (`account`) to fund a new identity at `identity_index`. `pubkeys_blob` is the SAME shared rich
/// registration key-row blob ID-08 uses (built by `IdentityPubkeyCodec`,
/// decoded by `decode_registration_pubkeys_blob` exactly like
/// [`Java_..._registerIdentityFromAddresses`]). `fallback_address` is the
/// REQUIRED `PlatformAddress`, as its storage bytes (the variant tag and the
/// hash: 21 bytes for a P2PKH or P2SH address, 33 for a P2PQKH or P2PQSH
/// one), that receives the value (minus a penalty) if creation fails a
/// stateful check; it is bound into the transition sighash. The bytes go
/// with their length to
/// `platform_wallet_manager_shielded_identity_create_from_pool_typed_with_wait_result`, which
/// decodes them and refuses a malformed address; from protocol version 16
/// the protocol refuses a P2PKH or P2SH fallback. `signer_handle` is the
/// Keystore identity signer (`mgr.signerHandle`). Blocks for the ~30s Halo 2
/// proof. Returns a tagged byte array, the tag one byte: on success a `0` tag
/// and the new 32-byte identity id; on an unconfirmed create
/// (`ErrorShieldedBroadcastUnconfirmed`, 17) a `4` tag, the 32-byte derived
/// id, the result's classes, its Platform refusal marker and an optional
/// UTF-8 diagnostic ([`shielded_create_payload`] has the layout). Every other failure throws without a
/// payload, including a create proven to have its inputs consumed without its
/// identity (`ErrorShieldedIdentityCreateInputsConsumed`, 91, one possible
/// cause being the penalty path).
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
/// The slot is filled only on success: an unconfirmed create returns its
/// payload with the evidence slot left empty, as the C function writes none.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedIdentityCreateFromPool(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    identity_index: jint,
    pubkeys_blob: JByteArray,
    denomination: jlong,
    fallback_address: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jni::sys::jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        if account < 0 {
            throw_sdk_exception(env, 1, "account must be non-negative");
            return ptr::null_mut();
        }
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        if denomination <= 0 {
            throw_sdk_exception(env, 1, "denomination must be positive");
            return ptr::null_mut();
        }
        if signer_handle == 0 {
            throw_sdk_exception(env, 1, "signerHandle must be non-null");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };

        let Some(decoded) = decode_registration_pubkeys_blob(env, &pubkeys_blob) else {
            return ptr::null_mut();
        };

        // The fallback PlatformAddress storage bytes, REQUIRED for Type-20.
        // Passed with their length; the FFI decodes them.
        let fallback = match read_opt_bytes(env, &fallback_address) {
            Ok(Some(v)) => v,
            Ok(None) => {
                throw_sdk_exception(env, 1, "fallbackAddress must not be null");
                return ptr::null_mut();
            }
            Err(()) => return ptr::null_mut(),
        };

        // Same rich rows as ID-01 / ID-08 — the caller stamps each key's DPP
        // role and any contract bounds; this path just marshals them.
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();

        let mut out_id = [0u8; 32];
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_identity_create_from_pool_typed_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account as u32,
                identity_index as u32,
                ffi_rows.as_ptr(),
                ffi_rows.len(),
                denomination as u64,
                fallback.as_ptr(),
                fallback.len(),
                signer_handle as *mut SignerHandle,
                &mut out_id as *mut [u8; 32],
                evidence.slot(wanted),
            )
        };
        let succeeded = result.code == PlatformWalletFFIResultCode::Success;
        // `decoded` / `ffi_rows` / `fallback` own the pointed-to buffers
        // through the blocking FFI call above.
        //
        // ErrorShieldedBroadcastUnconfirmed (17) is NOT routed through
        // take_pwffi_error: the C ABI writes `out_id` on that outcome too —
        // the identity may already be live on-chain, so the host must
        // retain the id and hold its derivation slot instead of retrying
        // into a duplicate. It and the success get a tagged payload
        // (`shielded_create_payload`), packed before the result is freed
        // because it copies the result's message (the underlying DAPI /
        // result-proof confirmation failure, which the registration
        // controller surfaces, as Swift does).
        let Some(packed) = shielded_create_payload(&out_id, &result) else {
            // Every other failure throws without a payload.
            take_pwffi_error(env, result);
            return ptr::null_mut();
        };
        let mut result = result;
        // SAFETY: `result` is the fresh result of the call above, already
        // copied into `packed`; free its message.
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        // The create already ran: a result the JVM cannot hold is a
        // handback failure.
        let packed = paid_byte_array(env, &packed);
        // Only a success has evidence; an unconfirmed create's payload goes
        // back with the slot left empty.
        if succeeded {
            evidence.deliver(env, &wait_result_out);
        }
        packed
    })
}

/// The unconfirmed tag of the shielded identity create payload, the layout
/// with the Platform refusal marker. Each layout took a new tag, so Kotlin
/// never reads a stale library's bytes as fields: `1` put the diagnostic
/// right after the id, `2` right after the retry, `3` right after the
/// consensus kind.
const SHIELDED_CREATE_UNCONFIRMED_TAG: u8 = 4;

/// Bytes of an unconfirmed shielded identity create payload before its
/// diagnostic: tag (1), identity id (32), delivery (1), retryable (1),
/// consensus code (4), consensus kind (1), Platform refusal (1).
const SHIELDED_CREATE_UNCONFIRMED_HEADER_LEN: usize = 1 + 32 + 1 + 1 + 4 + 1 + 1;

/// The tagged payload [`Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedIdentityCreateFromPool`]
/// returns and Kotlin's `decodeShieldedCreatePayload` reads, from the create's
/// `result` and the `identity_id` the C ABI wrote:
///
/// - success: `0 || identity_id[32] || delivery || retryable`;
/// - unconfirmed (`ErrorShieldedBroadcastUnconfirmed`, 17):
///   `4 || identity_id[32] || delivery || retryable || consensus_code_le[4]
///   || consensus_kind || platform_refusal || diagnostic_utf8`.
///
/// `delivery` is the `PlatformWalletFFIPaymentDelivery` discriminant (`None`
/// = 0 on success), `retryable` and `platform_refusal` are `0|1`, the
/// consensus code and kind are a node's consensus refusal (both 0 without
/// one), and the diagnostic is the result's message, empty when it has none.
/// Every value is the result's, read and never decided here. `None` for any
/// other failure, which throws without a payload.
fn shielded_create_payload(
    identity_id: &[u8; 32],
    result: &PlatformWalletFFIResult,
) -> Option<Vec<u8>> {
    let unconfirmed = match result.code {
        PlatformWalletFFIResultCode::Success => false,
        PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed => true,
        _ => return None,
    };
    let diagnostic: &[u8] = if unconfirmed && !result.message.is_null() {
        // SAFETY: a result's non-null message is a NUL-terminated string the
        // result owns until it is freed, and `result` is borrowed for as
        // long as the bytes are read.
        unsafe { CStr::from_ptr(result.message) }.to_bytes()
    } else {
        &[]
    };
    let mut packed = Vec::with_capacity(SHIELDED_CREATE_UNCONFIRMED_HEADER_LEN + diagnostic.len());
    packed.push(if unconfirmed {
        SHIELDED_CREATE_UNCONFIRMED_TAG
    } else {
        0
    });
    packed.extend_from_slice(identity_id);
    packed.push(result.payment_delivery as u8);
    packed.push(u8::from(result.retryable));
    if unconfirmed {
        packed.extend_from_slice(&result.consensus_code.to_le_bytes());
        packed.push(result.consensus_kind as u8);
        packed.push(u8::from(result.platform_refusal));
        packed.extend_from_slice(diagnostic);
    }
    Some(packed)
}

/// Read the optional 32-byte plan digest of a `…WithPlan` spend: `None` for
/// the plain spend, `Some(Some(digest))` for a well-formed one, `Some(None)`
/// after throwing raw code 1 naming `planDigest` (wrong length, null, or a
/// JNI error).
fn read_plan_digest(
    env: &mut JNIEnv,
    plan_digest: Option<&JByteArray>,
) -> Option<Option<[u8; 32]>> {
    plan_digest.map(|arr| read_id32(env, arr, "planDigest"))
}

/// What a pool spend whose plan form hands out no evidence runs: Rust's own
/// note selection, with the export's `wantWaitResult`, or the plan the user
/// confirmed. Only the selected spend can ask for the evidence: the plan
/// forms' `_with_wait_result` C functions wait on the bridging rule, so a
/// plan spend has no flag for the bridge to ignore.
#[derive(Clone, Copy)]
enum PoolSpend<'a, 'local> {
    Selected { want_wait_result: jboolean },
    Planned(&'a JByteArray<'local>),
}

impl<'a, 'local> PoolSpend<'a, 'local> {
    fn is_planned(&self) -> bool {
        matches!(self, Self::Planned(_))
    }
}

/// A [`PoolSpend`] with its plan's digest read: throws raw code 1 naming
/// `planDigest` and returns `None` for one that is not 32 bytes.
enum ReadPoolSpend {
    Selected { want_wait_result: jboolean },
    Planned([u8; 32]),
}

fn read_pool_spend(env: &mut JNIEnv, spend: PoolSpend) -> Option<ReadPoolSpend> {
    match spend {
        PoolSpend::Selected { want_wait_result } => {
            Some(ReadPoolSpend::Selected { want_wait_result })
        }
        PoolSpend::Planned(digest) => {
            read_id32(env, digest, "planDigest").map(ReadPoolSpend::Planned)
        }
    }
}

/// Sign check of a spend's `amount` before its unsigned cast: a negative
/// value would bit-cast huge. The plain spends also refuse zero here, as
/// they always have; a plan spend (`planned`) leaves zero to Rust, whose
/// spend refuses it with its own amount check. Throws raw code 1 naming
/// `amount` and returns `true` when refused.
fn reject_spend_amount(env: &mut JNIEnv, amount: jlong, planned: bool) -> bool {
    if amount < 0 || (amount == 0 && !planned) {
        let message = if planned {
            "amount must be non-negative"
        } else {
            "amount must be positive"
        };
        throw_sdk_exception(env, 1, message);
        return true;
    }
    false
}

/// Plan a shielded spend before it is confirmed: bridges
/// `platform_wallet_manager_shielded_plan_spend`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedPlanSpend`
/// (`PlatformWalletManagerShieldedSync.swift`). `kind` is the FFI's kind
/// byte (0 transfer, 1 unshield, 2 withdrawal, 4 identity top-up); Rust
/// refuses any other. A sweep passes `amount = 0` and `sweepAll = true`; a
/// sweep with an amount is Rust's `ErrorInvalidParameter`.
/// `coreFeePerByte` is the withdrawal's Core fee rate (0 for the other
/// kinds). A withdrawal planned here is priced for a P2PKH destination; a
/// withdrawal to another script is planned with `shieldedPlanWithdrawal`.
/// Only reads the shielded store: nothing is reserved or sent.
///
/// Returns a `ShieldedSpendPlanData` built with descriptor `(IIJJJJJI[B)V`
/// (kind, coreFeePerByte, amount, recipientAmount, fee, totalInput,
/// totalDebited, noteCount, digest). Unsigned values keep their bit
/// patterns; Kotlin maps them.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedPlanSpend(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    account: jint,
    kind: jint,
    amount: jlong,
    sweep_all: jboolean,
    core_fee_per_byte: jint,
) -> jni::sys::jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        // Sign checks at the boundary before the unsigned casts; the amount,
        // kind and rate rules are Rust's.
        if amount < 0 {
            throw_sdk_exception(env, 1, "amount must be non-negative");
            return ptr::null_mut();
        }
        if account < 0 {
            throw_sdk_exception(env, 1, "account must be non-negative");
            return ptr::null_mut();
        }
        if core_fee_per_byte < 0 {
            throw_sdk_exception(env, 1, "coreFeePerByte must be non-negative");
            return ptr::null_mut();
        }
        let Ok(kind) = u8::try_from(kind) else {
            throw_sdk_exception(env, 1, "kind must be a byte (0..=255)");
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut plan = platform_wallet_ffi::ShieldedSpendPlanFFI::default();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_plan_spend(
                manager_handle as Handle,
                wid.as_ptr(),
                account as u32,
                kind,
                amount as u64,
                sweep_all != JNI_FALSE,
                core_fee_per_byte as u32,
                &mut plan,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        shielded_spend_plan_to_java(env, &plan)
    })
}

/// Plan a withdrawal priced for its destination's Core script: bridges
/// `platform_wallet_manager_shielded_plan_withdrawal`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedPlanWithdrawal`
/// (`PlatformWalletManagerShieldedSync.swift`). Rust parses `toCoreAddress`
/// and prices the withdrawal with its script, the one
/// `shieldedWithdrawWithPlan` to the same address uses. A sweep passes
/// `amount = 0` and `sweepAll = true`. Only reads the shielded store:
/// nothing is reserved or sent. Returns a `ShieldedSpendPlanData` as
/// [`Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedPlanSpend`]
/// does.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedPlanWithdrawal(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    account: jint,
    to_core_address: JString,
    amount: jlong,
    sweep_all: jboolean,
    core_fee_per_byte: jint,
) -> jni::sys::jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        // Sign checks at the boundary before the unsigned casts; the address,
        // amount and rate rules are Rust's.
        if amount < 0 {
            throw_sdk_exception(env, 1, "amount must be non-negative");
            return ptr::null_mut();
        }
        if account < 0 {
            throw_sdk_exception(env, 1, "account must be non-negative");
            return ptr::null_mut();
        }
        if core_fee_per_byte < 0 {
            throw_sdk_exception(env, 1, "coreFeePerByte must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(to_addr) = read_cstring_required(env, &to_core_address, "toCoreAddress") else {
            return ptr::null_mut();
        };
        let mut plan = platform_wallet_ffi::ShieldedSpendPlanFFI::default();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_plan_withdrawal(
                manager_handle as Handle,
                wid.as_ptr(),
                account as u32,
                to_addr.as_ptr(),
                amount as u64,
                sweep_all != JNI_FALSE,
                core_fee_per_byte as u32,
                &mut plan,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        shielded_spend_plan_to_java(env, &plan)
    })
}

/// Build the Kotlin `ShieldedSpendPlanData` for `plan`: the one place its
/// constructor descriptor and field order live, shared with the test-only
/// `shielded_plan_test_hook` so the instrumented suite checks the same
/// construction a real quote takes. Null, with a Java exception pending,
/// when the JVM cannot allocate it.
pub(crate) fn shielded_spend_plan_to_java(
    env: &mut JNIEnv,
    plan: &platform_wallet_ffi::ShieldedSpendPlanFFI,
) -> jni::sys::jobject {
    let Ok(digest) = env.byte_array_from_slice(&plan.digest) else {
        return ptr::null_mut();
    };
    let digest = JObject::from(digest);
    match env.new_object(
        "org/dashfoundation/dashsdk/ffi/ShieldedSpendPlanData",
        "(IIJJJJJI[B)V",
        &[
            JValue::Int(jint::from(plan.kind)),
            JValue::Int(plan.core_fee_per_byte as jint),
            JValue::Long(plan.amount as jlong),
            JValue::Long(plan.recipient_amount as jlong),
            JValue::Long(plan.fee as jlong),
            JValue::Long(plan.total_input as jlong),
            JValue::Long(plan.total_debited as jlong),
            JValue::Int(plan.note_count as jint),
            JValue::Object(&digest),
        ],
    ) {
        Ok(obj) => obj.into_raw(),
        Err(_) => ptr::null_mut(),
    }
}

/// Shielded → shielded transfer (Type 16) — bridges
/// `platform_wallet_manager_shielded_transfer_with_wait_result`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedTransfer` (
/// `PlatformWalletManagerShieldedSync.swift`): spends notes from `account`
/// on `walletId` and creates a new note for `recipientRaw43` (the
/// recipient's raw 43-byte Orchard payment address — same shape
/// [`Java_..._shieldedDefaultAddress`] returns). `amount` is in credits
/// (1 DASH = 1e11). `memoText` is an optional UTF-8 memo attached to the
/// recipient's note (null / empty = no memo); Rust validates the 32-byte
/// UTF-8 limit and does the 36-byte on-chain encoding.
/// Calls the `_with_wait_result` form and returns the write's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedTransfer(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    recipient_raw43: JByteArray,
    amount: jlong,
    memo_text: JString,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        shielded_transfer_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            account,
            &recipient_raw43,
            amount,
            &memo_text,
            None,
            want_wait_result,
        )
    })
}

/// [`Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedTransfer`]
/// against a plan from `shieldedPlanSpend` — bridges
/// `platform_wallet_manager_shielded_transfer_with_plan_with_wait_result`. `planDigest` is the
/// plan's 32-byte digest; Rust refuses with `ErrorShieldedPlanChanged` (77),
/// before anything is reserved, when the notes no longer select it.
/// Calls the `_with_wait_result` form and returns the write's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedTransferWithPlan(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    recipient_raw43: JByteArray,
    amount: jlong,
    memo_text: JString,
    plan_digest: JByteArray,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        shielded_transfer_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            account,
            &recipient_raw43,
            amount,
            &memo_text,
            Some(&plan_digest),
            want_wait_result,
        )
    })
}

/// Body of the transfer bridges; `plan_digest` is `Some` for the plan call.
/// Both forms hand out the evidence: the result is the evidence JSON when
/// `want_wait_result` is set and the wallet wrote it, null otherwise (and
/// after throwing).
#[allow(clippy::too_many_arguments)]
fn shielded_transfer_bridge(
    env: &mut JNIEnv,
    manager_handle: jlong,
    wallet_id: &JByteArray,
    resolver_handle: jlong,
    account: jint,
    recipient_raw43: &JByteArray,
    amount: jlong,
    memo_text: &JString,
    plan_digest: Option<&JByteArray>,
    want_wait_result: jboolean,
) -> jstring {
    if reject_spend_amount(env, amount, plan_digest.is_some()) {
        return ptr::null_mut();
    }
    if account < 0 {
        throw_sdk_exception(env, 1, "account must be non-negative");
        return ptr::null_mut();
    }
    let Some(wid) = read_id32(env, wallet_id, "walletId") else {
        return ptr::null_mut();
    };
    let Some(recipient) = read_recipient43(env, recipient_raw43) else {
        return ptr::null_mut();
    };
    let digest = match read_plan_digest(env, plan_digest) {
        None => None,
        Some(Some(d)) => Some(d),
        Some(None) => return ptr::null_mut(),
    };
    // null / empty memo → null pointer (no memo). The CString owns the
    // bytes through the blocking FFI call below.
    let memo = match read_cstring_opt(env, memo_text, "memoText") {
        Ok(m) => m,
        Err(()) => return ptr::null_mut(),
    };
    let memo_ptr = memo.as_ref().map_or(ptr::null(), |c| c.as_ptr());
    let mut evidence = WaitResultOut::wallet();
    let result = unsafe {
        match digest {
            None => platform_wallet_ffi::platform_wallet_manager_shielded_transfer_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account as u32,
                recipient.as_ptr(),
                amount as u64,
                memo_ptr,
                evidence.slot(want_wait_result),
            ),
            Some(digest) => {
                platform_wallet_ffi::platform_wallet_manager_shielded_transfer_with_plan_with_wait_result(
                    manager_handle as Handle,
                    wid.as_ptr(),
                    resolver_handle as *mut MnemonicResolverHandle,
                    account as u32,
                    recipient.as_ptr(),
                    amount as u64,
                    memo_ptr,
                    digest.as_ptr(),
                    evidence.slot(want_wait_result),
                )
            }
        }
    };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }
    evidence.to_wallet_jstring(env)
}

/// Shielded → Platform unshield (Type 17) — bridges
/// `platform_wallet_manager_shielded_unshield_with_wait_result`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedUnshield`
/// (`PlatformWalletManagerShieldedSync.swift`): spends notes from
/// `account` on `walletId` and credits `toPlatformAddress`, a bech32m
/// string (`"dash1…"` mainnet / `"tdash1…"` testnet). Rust parses it via
/// `PlatformAddress::from_bech32m_string` and network-checks it, so the
/// host never hand-rolls the storage variant tag. `amount` is in credits.
/// Calls the `_with_wait_result` form and returns the write's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedUnshield(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    to_platform_address: JString,
    amount: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        shielded_unshield_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            account,
            &to_platform_address,
            amount,
            PoolSpend::Selected { want_wait_result },
        )
    })
}

/// [`Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedUnshield`]
/// against a plan — bridges
/// `platform_wallet_manager_shielded_unshield_with_plan`; `planDigest` as for
/// the transfer.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedUnshieldWithPlan(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    to_platform_address: JString,
    amount: jlong,
    plan_digest: JByteArray,
) {
    guard(&mut env, (), |env| {
        // Its evidence form waits on the bridging rule: the plan spend asks for none.
        let _ = shielded_unshield_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            account,
            &to_platform_address,
            amount,
            PoolSpend::Planned(&plan_digest),
        );
    })
}

/// Body of the unshield bridges; `spend` is [`PoolSpend::Planned`] for the plan
/// call, which asks for no evidence. The evidence JSON, or null.
#[allow(clippy::too_many_arguments)]
fn shielded_unshield_bridge(
    env: &mut JNIEnv,
    manager_handle: jlong,
    wallet_id: &JByteArray,
    resolver_handle: jlong,
    account: jint,
    to_platform_address: &JString,
    amount: jlong,
    spend: PoolSpend,
) -> jstring {
    if reject_spend_amount(env, amount, spend.is_planned()) {
        return ptr::null_mut();
    }
    if account < 0 {
        throw_sdk_exception(env, 1, "account must be non-negative");
        return ptr::null_mut();
    }
    let Some(wid) = read_id32(env, wallet_id, "walletId") else {
        return ptr::null_mut();
    };
    let Some(to_addr) = read_cstring_required(env, to_platform_address, "toPlatformAddress") else {
        return ptr::null_mut();
    };
    let Some(spend) = read_pool_spend(env, spend) else {
        return ptr::null_mut();
    };
    let mut evidence = WaitResultOut::wallet();
    let result = unsafe {
        match spend {
            ReadPoolSpend::Selected { want_wait_result } => {
                platform_wallet_ffi::platform_wallet_manager_shielded_unshield_with_wait_result(
                    manager_handle as Handle,
                    wid.as_ptr(),
                    resolver_handle as *mut MnemonicResolverHandle,
                    account as u32,
                    to_addr.as_ptr(),
                    amount as u64,
                    evidence.slot(want_wait_result),
                )
            }
            ReadPoolSpend::Planned(digest) => {
                platform_wallet_ffi::platform_wallet_manager_shielded_unshield_with_plan(
                    manager_handle as Handle,
                    wid.as_ptr(),
                    resolver_handle as *mut MnemonicResolverHandle,
                    account as u32,
                    to_addr.as_ptr(),
                    amount as u64,
                    digest.as_ptr(),
                )
            }
        }
    };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }
    evidence.to_wallet_jstring(env)
}

/// Shielded to existing-identity top-up (Type 22), bridging
/// `platform_wallet_manager_shielded_identity_top_up_from_pool_with_wait_result`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedIdentityTopUpFromPool`
/// (`PlatformWalletManagerShieldedSync.swift`): spends notes from
/// `account` on `walletId` and credits `amount` to the EXISTING identity
/// `identity_id` (32 bytes). The identity only has to exist on Platform;
/// it does not have to be one this wallet manages. The flat pool-paid fee
/// (`estimateShieldedFee` kind 4) is spent from the notes on top of
/// `amount`. `resolver_handle` supplies the transient spend authority
/// exactly as for [`Java_..._shieldedUnshield`].
/// Calls the `_with_wait_result` form and returns the write's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedIdentityTopUpFromPool(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    identity_id: JByteArray,
    amount: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        shielded_identity_top_up_from_pool_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            account,
            &identity_id,
            amount,
            PoolSpend::Selected { want_wait_result },
        )
    })
}

/// [`Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedIdentityTopUpFromPool`]
/// against a plan — bridges
/// `platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan`;
/// `planDigest` as for the transfer.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedIdentityTopUpFromPoolWithPlan(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    identity_id: JByteArray,
    amount: jlong,
    plan_digest: JByteArray,
) {
    guard(&mut env, (), |env| {
        // Its evidence form waits on the bridging rule: the plan spend asks for none.
        let _ = shielded_identity_top_up_from_pool_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            account,
            &identity_id,
            amount,
            PoolSpend::Planned(&plan_digest),
        );
    })
}

/// Body of the identity top-up bridges; `spend` is [`PoolSpend::Planned`] for
/// the plan call, which asks for no evidence. The evidence JSON, or null.
#[allow(clippy::too_many_arguments)]
fn shielded_identity_top_up_from_pool_bridge(
    env: &mut JNIEnv,
    manager_handle: jlong,
    wallet_id: &JByteArray,
    resolver_handle: jlong,
    account: jint,
    identity_id: &JByteArray,
    amount: jlong,
    spend: PoolSpend,
) -> jstring {
    if reject_spend_amount(env, amount, spend.is_planned()) {
        return ptr::null_mut();
    }
    if account < 0 {
        throw_sdk_exception(env, 1, "account must be non-negative");
        return ptr::null_mut();
    }
    let Some(wid) = read_id32(env, wallet_id, "walletId") else {
        return ptr::null_mut();
    };
    let Some(ident) = read_id32(env, identity_id, "identityId") else {
        return ptr::null_mut();
    };
    let Some(spend) = read_pool_spend(env, spend) else {
        return ptr::null_mut();
    };
    let mut evidence = WaitResultOut::wallet();
    let result = unsafe {
        match spend {
            ReadPoolSpend::Selected { want_wait_result } => platform_wallet_ffi::platform_wallet_manager_shielded_identity_top_up_from_pool_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account as u32,
                ident.as_ptr(),
                amount as u64,
                evidence.slot(want_wait_result),
            ),
            ReadPoolSpend::Planned(digest) => {
                platform_wallet_ffi::platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan(
                    manager_handle as Handle,
                    wid.as_ptr(),
                    resolver_handle as *mut MnemonicResolverHandle,
                    account as u32,
                    ident.as_ptr(),
                    amount as u64,
                    digest.as_ptr(),
                )
            }
        }
    };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }
    evidence.to_wallet_jstring(env)
}

/// Shielded → Core L1 withdrawal (Type 19) — bridges
/// `platform_wallet_manager_shielded_withdraw_with_wait_result`.
///
/// Mirrors Swift's `PlatformWalletManager.shieldedWithdraw`
/// (`PlatformWalletManagerShieldedSync.swift`): spends notes from
/// `account` on `walletId` and creates an L1 withdrawal to `toCoreAddress`
/// (Base58Check string; Rust parses it and verifies the network).
/// `amount` is in credits — the network converts to L1 duffs at the
/// 1000:1 rate. `coreFeePerByte` is the L1 fee rate in duffs/byte: a
/// non-zero Fibonacci number, usually `WithdrawalFees.defaultCoreFeePerByte`.
/// Calls the `_with_wait_result` form and returns the write's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedWithdraw(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    to_core_address: JString,
    amount: jlong,
    core_fee_per_byte: jint,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        shielded_withdraw_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            account,
            &to_core_address,
            amount,
            core_fee_per_byte,
            PoolSpend::Selected { want_wait_result },
        )
    })
}

/// [`Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedWithdraw`]
/// against a plan — bridges
/// `platform_wallet_manager_shielded_withdraw_with_plan`; `planDigest` as for
/// the transfer. `coreFeePerByte` must be the plan's rate: another rate that
/// passes Rust's withdrawal preflight is refused with
/// `ErrorShieldedPlanChanged`, an invalid one (zero, or not a Fibonacci
/// number) by that preflight. A zero amount or rate is Rust's refusal here,
/// not this bridge's.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedWithdrawWithPlan(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    to_core_address: JString,
    amount: jlong,
    core_fee_per_byte: jint,
    plan_digest: JByteArray,
) {
    guard(&mut env, (), |env| {
        // Its evidence form waits on the bridging rule: the plan spend asks for none.
        let _ = shielded_withdraw_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            account,
            &to_core_address,
            amount,
            core_fee_per_byte,
            PoolSpend::Planned(&plan_digest),
        );
    })
}

/// Body of the withdraw bridges; `spend` is [`PoolSpend::Planned`] for the plan
/// call, which asks for no evidence. The evidence JSON, or null.
#[allow(clippy::too_many_arguments)]
fn shielded_withdraw_bridge(
    env: &mut JNIEnv,
    manager_handle: jlong,
    wallet_id: &JByteArray,
    resolver_handle: jlong,
    account: jint,
    to_core_address: &JString,
    amount: jlong,
    core_fee_per_byte: jint,
    spend: PoolSpend,
) -> jstring {
    if reject_spend_amount(env, amount, spend.is_planned()) {
        return ptr::null_mut();
    }
    if account < 0 {
        throw_sdk_exception(env, 1, "account must be non-negative");
        return ptr::null_mut();
    }
    // A negative rate would bit-cast huge. The plain withdrawal also
    // refuses zero here, as it always has (an unrelayable L1 withdrawal); a
    // plan withdrawal leaves zero to Rust's withdrawal preflight.
    if core_fee_per_byte < 0 || (core_fee_per_byte == 0 && !spend.is_planned()) {
        let message = if spend.is_planned() {
            "coreFeePerByte must be non-negative"
        } else {
            "coreFeePerByte must be positive"
        };
        throw_sdk_exception(env, 1, message);
        return ptr::null_mut();
    }
    let Some(wid) = read_id32(env, wallet_id, "walletId") else {
        return ptr::null_mut();
    };
    let Some(to_addr) = read_cstring_required(env, to_core_address, "toCoreAddress") else {
        return ptr::null_mut();
    };
    let Some(spend) = read_pool_spend(env, spend) else {
        return ptr::null_mut();
    };
    let mut evidence = WaitResultOut::wallet();
    let result = unsafe {
        match spend {
            ReadPoolSpend::Selected { want_wait_result } => {
                platform_wallet_ffi::platform_wallet_manager_shielded_withdraw_with_wait_result(
                    manager_handle as Handle,
                    wid.as_ptr(),
                    resolver_handle as *mut MnemonicResolverHandle,
                    account as u32,
                    to_addr.as_ptr(),
                    amount as u64,
                    core_fee_per_byte as u32,
                    evidence.slot(want_wait_result),
                )
            }
            ReadPoolSpend::Planned(digest) => {
                platform_wallet_ffi::platform_wallet_manager_shielded_withdraw_with_plan(
                    manager_handle as Handle,
                    wid.as_ptr(),
                    resolver_handle as *mut MnemonicResolverHandle,
                    account as u32,
                    to_addr.as_ptr(),
                    amount as u64,
                    core_fee_per_byte as u32,
                    digest.as_ptr(),
                )
            }
        }
    };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }
    evidence.to_wallet_jstring(env)
}

/// Prepare the dedicated shielded account of a wallet-owned identity and
/// return its default 43-byte raw Orchard address. Bridges
/// `platform_wallet_manager_prepare_shielded_identity_address`; publishes
/// nothing and moves no funds. Throws on failure and returns null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_prepareShieldedIdentityAddress(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    identity_id: JByteArray,
) -> jni::sys::jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let mut address = [0u8; 43];
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_prepare_shielded_identity_address(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                id.as_ptr(),
                address.as_mut_ptr(),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        env.byte_array_from_slice(&address)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Shielded tips to a DashPay username ───────────────────────────────
//
// Each export is one call into `platform_wallet_ffi::shielded_tip`. Nothing
// is decided here: the wallet says what a typed amount is, whom a name pays,
// whether that changed, whether an earlier payment is unresolved, which
// account pays and whether an identity's balance is known. A JVM value the
// C type cannot carry (a negative amount or account, an id of the wrong
// length, a string that holds a NUL or an unpaired surrogate) throws code 1
// before the C call; every other argument reaches Rust as given, the empty
// string included.

/// Bytes of the review BLOB: the fields of [`ShieldedTipReviewFFI`].
const TIP_REVIEW_BLOB_LEN: usize = 32 + 43 + 1 + 32 + 43 + 1;
/// Bytes of the balance BLOB: the fields of [`ShieldedIdentityBalanceFFI`].
const IDENTITY_BALANCE_BLOB_LEN: usize = 1 + 4 + 8;

/// Read a Java `String` exactly as the caller built it, into an owned
/// `CString`, the empty string included; throws and returns `None` for JVM
/// null and for a string that cannot cross intact: one that does not read,
/// holds an unpaired surrogate, or holds a NUL (a C string ends at its
/// first). A caller for which null is a value checks for it first.
///
/// The string is read through [`read_jcstring`], which decodes the UTF-16
/// code units strictly. Unlike [`read_cstring_required`] an empty string
/// passes, for Rust to judge.
fn read_cstring_exact(env: &mut JNIEnv, s: &JString, field: &str) -> Option<std::ffi::CString> {
    if s.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} was null"));
        return None;
    }
    match read_jcstring(env, s) {
        Ok(c) => Some(c),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} contained a NUL"));
            None
        }
        Err(JCStringError::Read(JStringError::MalformedUtf16)) => {
            throw_sdk_exception(env, 1, &format!("{field} is not valid UTF-16"));
            None
        }
        Err(JCStringError::Read(e)) => {
            // `e` names the JNI failure (never the text)
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} string {e}"));
            None
        }
    }
}

/// The review as one BLOB, its fields in the struct's order:
/// `u8[32] recipientIdentityId, u8[43] recipientAddress, u8 change
/// (0 new, 1 unchanged, 2 changed, 3 maybe paid), u8[32] previousIdentityId,
/// u8[43] previousAddress, u8 unresolved (0 or 1)`. The previous recipient
/// crosses as the C struct holds it: zero unless the recipient changed or an
/// earlier tip may have paid it.
fn tip_review_blob(review: &ShieldedTipReviewFFI) -> Vec<u8> {
    let mut blob = Vec::with_capacity(TIP_REVIEW_BLOB_LEN);
    blob.extend_from_slice(&review.recipient_identity_id);
    blob.extend_from_slice(&review.recipient_address);
    // Matched in full, so a case added to the C enum does not compile until
    // it is given a tag here and a branch in Kotlin's decoder.
    blob.push(match review.change {
        ShieldedTipRecipientChangeFFI::New => 0,
        ShieldedTipRecipientChangeFFI::Unchanged => 1,
        ShieldedTipRecipientChangeFFI::Changed => 2,
        ShieldedTipRecipientChangeFFI::MaybePaid => 3,
    });
    blob.extend_from_slice(&review.previous_identity_id);
    blob.extend_from_slice(&review.previous_address);
    blob.push(u8::from(review.unresolved));
    blob
}

/// The balance as one big-endian BLOB, its fields in the struct's order:
/// `u8 state (0 unverified, 1 unavailable, 2 available), u32 account,
/// u64 credits`.
fn identity_balance_blob(balance: &ShieldedIdentityBalanceFFI) -> Vec<u8> {
    let mut blob = Vec::with_capacity(IDENTITY_BALANCE_BLOB_LEN);
    // Matched in full, as the review's change is.
    blob.push(match balance.state {
        ShieldedIdentityBalanceStateFFI::Unverified => 0,
        ShieldedIdentityBalanceStateFFI::Unavailable => 1,
        ShieldedIdentityBalanceStateFFI::Available => 2,
    });
    blob.extend_from_slice(&balance.account.to_be_bytes());
    blob.extend_from_slice(&balance.credits.to_be_bytes());
    blob
}

/// The received payments as one big-endian BLOB: `u8 isEstablished,
/// u8 isAccountProved, u8 isEveryContactKnown, u64 loneTransferFee,
/// u64 movableCredits, u64 unspentFromContacts, u32 count`, then for each payment
/// `u8[32] noteCommitment, u8 paidTo (0 other, 1 a contact, 2 an unknown
/// contact), u8[32] contactId, u64 credits, u64 seenAtHeight, u64 firstSeenMs
/// (0 unknown), u8 isSpent, u8 needsOthersToSpend`.
fn received_payments_blob(
    received: &ReceivedShieldedPaymentsFFI,
    payments: &[ReceivedShieldedPaymentFFI],
) -> Vec<u8> {
    let mut blob = vec![
        u8::from(received.is_established),
        u8::from(received.is_account_proved),
        u8::from(received.is_every_contact_known),
    ];
    for value in [
        received.lone_transfer_fee,
        received.movable_credits,
        received.unspent_from_contacts,
    ] {
        blob.extend_from_slice(&value.to_be_bytes());
    }
    // An account holds far fewer notes than a u32 counts
    blob.extend_from_slice(&(payments.len() as u32).to_be_bytes());
    for payment in payments {
        blob.extend_from_slice(&payment.note_commitment);
        // Matched in full, as the review's change is.
        blob.push(match payment.paid_to {
            PaidShieldedAddressFFI::Other => 0,
            PaidShieldedAddressFFI::OfContact => 1,
            PaidShieldedAddressFFI::OfUnknownContact => 2,
        });
        blob.extend_from_slice(&payment.contact_id);
        for value in [
            payment.credits,
            payment.seen_at_height,
            payment.first_seen_ms,
        ] {
            blob.extend_from_slice(&value.to_be_bytes());
        }
        blob.push(u8::from(payment.is_spent));
        blob.push(u8::from(payment.needs_others_to_spend));
    }
    blob
}

/// Parse a tip amount the user typed in DASH into exact credits. Bridges
/// `platform_wallet_parse_shielded_tip_amount`; a pure parse with no handle.
/// Throws the wallet's refusal of the text (`ErrorInvalidParameter`, shifted
/// by `PWFFI_CODE_OFFSET`), and code 1 for credits a `long` cannot carry;
/// returns 0 after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_parseShieldedTipAmount(
    mut env: JNIEnv,
    _class: JClass,
    amount_text: JString,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        let Some(text) = read_cstring_exact(env, &amount_text, "amountText") else {
            return 0;
        };
        let mut credits: u64 = 0;
        let result =
            unsafe { platform_wallet_parse_shielded_tip_amount(text.as_ptr(), &mut credits) };
        if take_pwffi_error(env, result) {
            return 0;
        }
        match jlong::try_from(credits) {
            Ok(credits) => credits,
            Err(_) => {
                throw_sdk_exception(env, 1, &format!("{credits} credits do not fit a long"));
                0
            }
        }
    })
}

/// The text a shielded note memo carries, for display. Bridges
/// `platform_wallet_shielded_memo_text`; a pure read with no handle. `memo`
/// is the memo a shielded activity row stores, passed as stored. Returns JVM
/// null when Rust finds no text to show in it (no memo, an empty text, a memo
/// that is not text, bytes that are not one 36-byte memo, or a text with a
/// NUL character). Throws code 1 for a null or unreadable `memo`, and for a
/// text the JVM cannot hold; returns null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedMemoText(
    mut env: JNIEnv,
    _class: JClass,
    memo: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if memo.is_null() {
            throw_sdk_exception(env, 1, "memo byte[] was null");
            return ptr::null_mut();
        }
        let bytes = match env.convert_byte_array(&memo) {
            Ok(bytes) => bytes,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "memo byte[] was invalid");
                return ptr::null_mut();
            }
        };
        let mut text: *mut c_char = ptr::null_mut();
        let result =
            unsafe { platform_wallet_shielded_memo_text(bytes.as_ptr(), bytes.len(), &mut text) };
        if take_pwffi_error(env, result) || text.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: a non-null `text` is the NUL-terminated string the call
        // wrote, owned here and freed once, right after it is read.
        let value = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_string_free(text) };
        match env.new_string(value) {
            Ok(string) => string.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "the memo text could not be returned");
                ptr::null_mut()
            }
        }
    })
}

/// Resolve `username` for the user to confirm a shielded tip. Bridges
/// `platform_wallet_manager_review_shielded_tip`; changes nothing and moves
/// no funds. Returns the review as the BLOB [`tip_review_blob`] documents.
/// Throws on failure and returns null.
///
/// The payer is named as `sendShieldedTip` names it, and must be the one the
/// send will name: a non-null `sourceIdentityId` (32 bytes) is that wallet
/// identity and `sourceAccount` is ignored; a null one is account
/// `sourceAccount`.
///
/// `contactIdentityId` is the saved contact's identity id (32 bytes) when the
/// tip starts from a contact: a name that now resolves to another identity is
/// refused with the recipient-mismatch code (86). JVM null when the user
/// typed the name; a non-null array of the wrong length throws code 1.
///
/// A name that does not exist is refused with code 95, and one with no valid
/// published shielded address with code 96.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_reviewShieldedTip(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    source_identity_id: JByteArray,
    source_account: jint,
    username: JString,
    contact_identity_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if source_account < 0 {
            throw_sdk_exception(env, 1, "sourceAccount must not be negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        // JVM null: the payer is `sourceAccount`.
        let source_identity = if source_identity_id.is_null() {
            None
        } else {
            let Some(id) = read_id32(env, &source_identity_id, "sourceIdentityId") else {
                return ptr::null_mut();
            };
            Some(id)
        };
        let source_identity_ptr = source_identity
            .as_ref()
            .map_or(ptr::null(), |id| id.as_ptr());
        let Some(name) = read_cstring_exact(env, &username, "username") else {
            return ptr::null_mut();
        };
        // JVM null: the user typed the name, no identity is expected.
        let contact_identity = if contact_identity_id.is_null() {
            None
        } else {
            let Some(id) = read_id32(env, &contact_identity_id, "contactIdentityId") else {
                return ptr::null_mut();
            };
            Some(id)
        };
        let contact_identity_ptr = contact_identity
            .as_ref()
            .map_or(ptr::null(), |id| id.as_ptr());
        let mut review = ShieldedTipReviewFFI::default();
        let result = unsafe {
            platform_wallet_manager_review_shielded_tip(
                manager_handle as Handle,
                wid.as_ptr(),
                source_identity_ptr,
                source_account as u32,
                name.as_ptr(),
                contact_identity_ptr,
                &mut review,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        env.byte_array_from_slice(&tip_review_blob(&review))
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Send a shielded tip of `amount` credits to `username`. Bridges
/// `platform_wallet_manager_send_shielded_tip_with_wait_result`.
///
/// `expectedIdentityId` (32 bytes) and `expectedAddress` (43 bytes) are the
/// recipient a review returned, passed back unchanged. A non-null
/// `sourceIdentityId` pays from that wallet identity's own shielded account
/// and `sourceAccount` is ignored; a null one pays from account
/// `sourceAccount`. `contactIdentityId` is not the reviewed recipient: it is
/// the saved contact's identity id (32 bytes) when the tip starts from a
/// contact, and a reviewed recipient of another identity is refused with the
/// recipient-mismatch code (86); JVM null when the user typed the name, and a
/// non-null array of the wrong length throws code 1. `resolverHandle` is passed as
/// [`Java_..._shieldedTransfer`] passes it. A null `memoText` is no memo; a
/// supplied one crosses exactly ([`read_cstring_exact`]) or is refused.
///
/// Errors are thrown as the other note-spending exports throw them: the
/// spend-unconfirmed code (18) means the tip may have left the wallet and
/// must never be sent again. The tip-pending code (85), the
/// recipient-mismatch code (86), and the codes for a name that does not exist
/// (95), no valid published shielded address (96) and a recipient that differs
/// from the reviewed one (97) mean it was refused and nothing was sent.
/// Calls the `_with_wait_result` form and returns the write's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_sendShieldedTip(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    source_identity_id: JByteArray,
    source_account: jint,
    username: JString,
    expected_identity_id: JByteArray,
    expected_address: JByteArray,
    contact_identity_id: JByteArray,
    amount: jlong,
    memo_text: JString,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        send_shielded_tip_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            &source_identity_id,
            source_account,
            &username,
            &expected_identity_id,
            &expected_address,
            &contact_identity_id,
            amount,
            &memo_text,
            PoolSpend::Selected { want_wait_result },
        )
    })
}

/// [`Java_org_dashfoundation_dashsdk_ffi_FundingNative_sendShieldedTip`]
/// against a plan — bridges `platform_wallet_manager_send_shielded_tip_with_plan`.
/// `planDigest` is the 32-byte digest of a transfer plan of the paying
/// account from `shieldedPlanSpend`; Rust refuses with
/// `ErrorShieldedPlanChanged` (77), nothing reserved or sent and the
/// recipient on file left as it was, when the plan no longer holds. A digest
/// of another length throws code 1 naming `planDigest`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_sendShieldedTipWithPlan(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    source_identity_id: JByteArray,
    source_account: jint,
    username: JString,
    expected_identity_id: JByteArray,
    expected_address: JByteArray,
    contact_identity_id: JByteArray,
    amount: jlong,
    memo_text: JString,
    plan_digest: JByteArray,
) {
    guard(&mut env, (), |env| {
        // Its evidence form waits on the bridging rule: the plan spend asks for none.
        let _ = send_shielded_tip_bridge(
            env,
            manager_handle,
            &wallet_id,
            resolver_handle,
            &source_identity_id,
            source_account,
            &username,
            &expected_identity_id,
            &expected_address,
            &contact_identity_id,
            amount,
            &memo_text,
            PoolSpend::Planned(&plan_digest),
        );
    })
}

/// Body of the tip bridges; `plan_digest` is `Some` for the plan call.
#[allow(clippy::too_many_arguments)]
fn send_shielded_tip_bridge(
    env: &mut JNIEnv,
    manager_handle: jlong,
    wallet_id: &JByteArray,
    resolver_handle: jlong,
    source_identity_id: &JByteArray,
    source_account: jint,
    username: &JString,
    expected_identity_id: &JByteArray,
    expected_address: &JByteArray,
    contact_identity_id: &JByteArray,
    amount: jlong,
    memo_text: &JString,
    spend: PoolSpend,
) -> jstring {
    // A negative value has no unsigned form: never bit-cast it.
    if amount < 0 {
        throw_sdk_exception(env, 1, "amount must not be negative");
        return ptr::null_mut();
    }
    if source_account < 0 {
        throw_sdk_exception(env, 1, "sourceAccount must not be negative");
        return ptr::null_mut();
    }
    let Some(wid) = read_id32(env, wallet_id, "walletId") else {
        return ptr::null_mut();
    };
    // JVM null: pay from `sourceAccount`.
    let source_identity = if source_identity_id.is_null() {
        None
    } else {
        let Some(id) = read_id32(env, source_identity_id, "sourceIdentityId") else {
            return ptr::null_mut();
        };
        Some(id)
    };
    let source_identity_ptr = source_identity
        .as_ref()
        .map_or(ptr::null(), |id| id.as_ptr());
    let Some(name) = read_cstring_exact(env, username, "username") else {
        return ptr::null_mut();
    };
    let Some(expected_id) = read_id32(env, expected_identity_id, "expectedIdentityId") else {
        return ptr::null_mut();
    };
    let Some(expected_addr) = read_fixed_bytes::<43>(env, expected_address, "expectedAddress")
    else {
        return ptr::null_mut();
    };
    // JVM null: the user typed the name, no identity is expected.
    let contact_identity = if contact_identity_id.is_null() {
        None
    } else {
        let Some(id) = read_id32(env, contact_identity_id, "contactIdentityId") else {
            return ptr::null_mut();
        };
        Some(id)
    };
    let contact_identity_ptr = contact_identity
        .as_ref()
        .map_or(ptr::null(), |id| id.as_ptr());
    let Some(spend) = read_pool_spend(env, spend) else {
        return ptr::null_mut();
    };
    // Only JVM null is no memo here. A memo that was supplied crosses
    // as it is, the empty string included (Rust reads that as no memo),
    // or is refused: never dropped because it did not read. The CString
    // owns the bytes through the blocking FFI call below.
    let memo = if memo_text.is_null() {
        None
    } else {
        let Some(memo) = read_cstring_exact(env, memo_text, "memoText") else {
            return ptr::null_mut();
        };
        Some(memo)
    };
    let memo_ptr = memo.as_ref().map_or(ptr::null(), |c| c.as_ptr());
    let mut evidence = WaitResultOut::wallet();
    let result = unsafe {
        match spend {
            ReadPoolSpend::Selected { want_wait_result } => {
                platform_wallet_manager_send_shielded_tip_with_wait_result(
                    manager_handle as Handle,
                    wid.as_ptr(),
                    resolver_handle as *mut MnemonicResolverHandle,
                    source_identity_ptr,
                    source_account as u32,
                    name.as_ptr(),
                    expected_id.as_ptr(),
                    expected_addr.as_ptr(),
                    contact_identity_ptr,
                    amount as u64,
                    memo_ptr,
                    evidence.slot(want_wait_result),
                )
            }
            ReadPoolSpend::Planned(digest) => platform_wallet_manager_send_shielded_tip_with_plan(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                source_identity_ptr,
                source_account as u32,
                name.as_ptr(),
                expected_id.as_ptr(),
                expected_addr.as_ptr(),
                contact_identity_ptr,
                amount as u64,
                memo_ptr,
                digest.as_ptr(),
            ),
        }
    };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }
    evidence.to_wallet_jstring(env)
}

/// The shielded balance of a wallet identity's own account. Bridges
/// `platform_wallet_manager_shielded_identity_balance`; reads local state
/// only. Returns the balance as the BLOB [`identity_balance_blob`]
/// documents. Throws on failure and returns null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_shieldedIdentityBalance(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    identity_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let mut balance = ShieldedIdentityBalanceFFI::default();
        let result = unsafe {
            platform_wallet_manager_shielded_identity_balance(
                manager_handle as Handle,
                wid.as_ptr(),
                id.as_ptr(),
                &mut balance,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        env.byte_array_from_slice(&identity_balance_blob(&balance))
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// The shielded payments a wallet identity received in its own account, each
/// with the contact whose address was paid. Bridges
/// `platform_wallet_manager_received_shielded_payments`; reads local state
/// only. Returns the BLOB [`received_payments_blob`] documents. Throws on
/// failure and returns null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_FundingNative_receivedShieldedPayments(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    identity_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let mut received = ReceivedShieldedPaymentsFFI::EMPTY;
        let result = unsafe {
            platform_wallet_manager_received_shielded_payments(
                manager_handle as Handle,
                wid.as_ptr(),
                id.as_ptr(),
                &mut received,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let payments = if received.payments.is_null() {
            &[]
        } else {
            // SAFETY: a non-null `payments` is the array of `count` payments the
            // call wrote, released right after it is read.
            unsafe { std::slice::from_raw_parts(received.payments, received.count) }
        };
        let blob = received_payments_blob(&received, payments);
        unsafe { platform_wallet_received_shielded_payments_free(&mut received) };
        env.byte_array_from_slice(&blob)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_wallet_ffi::error::{
        PlatformWalletFFIConsensusErrorKind, PlatformWalletFFIPaymentDelivery,
    };

    /// The unconfirmed layout `decodeShieldedCreatePayload` reads on the
    /// Kotlin side: tag 4, the id, the result's classes, its consensus
    /// refusal, its Platform refusal marker, then its message.
    #[test]
    fn should_pack_the_platform_refusal_marker_of_an_unconfirmed_create() {
        let mut result = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed,
            "refusé",
        );
        result.consensus_code = 40_719;
        result.consensus_kind = PlatformWalletFFIConsensusErrorKind::State;
        result.payment_delivery = PlatformWalletFFIPaymentDelivery::MaybeSent;
        result.platform_refusal = true;
        let packed = shielded_create_payload(&[7; 32], &result)
            .expect("an unconfirmed create has a payload");
        assert_eq!(packed[0], 4, "tag");
        assert_eq!(packed[1..33], [7; 32]);
        assert_eq!(packed[33], 2, "MaybeSent");
        assert_eq!(packed[34], 0, "not retryable");
        assert_eq!(packed[35..39], 40_719u32.to_le_bytes());
        assert_eq!(packed[39], 4, "State");
        assert_eq!(packed[40], 1, "Platform's refusal");
        assert_eq!(
            &packed[SHIELDED_CREATE_UNCONFIRMED_HEADER_LEN..],
            "refusé".as_bytes()
        );

        // The marker and the retry are the result's, whatever the rest.
        result.platform_refusal = false;
        result.retryable = true;
        let unmarked = shielded_create_payload(&[7; 32], &result)
            .expect("an unconfirmed create has a payload");
        assert_eq!(unmarked[34], 1, "retryable");
        assert_eq!(unmarked[40], 0, "not marked");
    }

    /// An unconfirmed create without a message ends at the header.
    #[test]
    fn should_pack_an_unconfirmed_create_without_a_message() {
        let mut result = PlatformWalletFFIResult::ok();
        result.code = PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed;
        result.payment_delivery = PlatformWalletFFIPaymentDelivery::MaybeSent;
        let packed = shielded_create_payload(&[7; 32], &result)
            .expect("an unconfirmed create has a payload");
        assert_eq!(packed.len(), SHIELDED_CREATE_UNCONFIRMED_HEADER_LEN);
        assert_eq!(packed[0], 4);
        assert_eq!(packed[35..], [0; 6], "no consensus refusal, not marked");
    }

    /// A success is its tag, the id and the result's classes, nothing more.
    #[test]
    fn should_pack_a_success_as_the_id_and_its_classes() {
        let packed = shielded_create_payload(&[7; 32], &PlatformWalletFFIResult::ok())
            .expect("a success has a payload");
        let mut expected = vec![0];
        expected.extend_from_slice(&[7; 32]);
        expected.extend_from_slice(&[0, 0]);
        assert_eq!(packed, expected);
    }

    /// Every other failure throws instead, so it gets no payload.
    #[test]
    fn should_give_no_payload_for_any_other_failure() {
        let mut consumed = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorShieldedIdentityCreateInputsConsumed,
            "inputs consumed",
        );
        consumed.platform_refusal = true;
        assert_eq!(shielded_create_payload(&[7; 32], &consumed), None);
    }

    /// The layout `decodeShieldedTipReview` reads on the Kotlin side.
    #[test]
    fn should_write_the_tip_review_fields_in_the_struct_order() {
        let blob = tip_review_blob(&ShieldedTipReviewFFI {
            recipient_identity_id: [1; 32],
            recipient_address: [2; 43],
            change: ShieldedTipRecipientChangeFFI::Changed,
            previous_identity_id: [3; 32],
            previous_address: [4; 43],
            unresolved: true,
        });
        assert_eq!(blob.len(), TIP_REVIEW_BLOB_LEN);
        assert_eq!(blob[..32], [1; 32]);
        assert_eq!(blob[32..75], [2; 43]);
        assert_eq!(blob[75], 2);
        assert_eq!(blob[76..108], [3; 32]);
        assert_eq!(blob[108..151], [4; 43]);
        assert_eq!(blob[151], 1);

        let new = tip_review_blob(&ShieldedTipReviewFFI::default());
        assert_eq!(new, vec![0; TIP_REVIEW_BLOB_LEN]);
        let unchanged = tip_review_blob(&ShieldedTipReviewFFI {
            change: ShieldedTipRecipientChangeFFI::Unchanged,
            ..ShieldedTipReviewFFI::default()
        });
        assert_eq!(unchanged[75], 1);
        let maybe_paid = tip_review_blob(&ShieldedTipReviewFFI {
            change: ShieldedTipRecipientChangeFFI::MaybePaid,
            ..ShieldedTipReviewFFI::default()
        });
        assert_eq!(maybe_paid[75], 3);
    }

    /// The layout `decodeShieldedIdentityBalance` reads on the Kotlin side.
    #[test]
    fn should_write_the_identity_balance_fields_big_endian() {
        let blob = identity_balance_blob(&ShieldedIdentityBalanceFFI {
            state: ShieldedIdentityBalanceStateFFI::Available,
            account: 0x4000_0001,
            credits: 0x0102_0304_0506_0708,
        });
        assert_eq!(blob, vec![2, 0x40, 0, 0, 1, 1, 2, 3, 4, 5, 6, 7, 8],);
        assert_eq!(blob.len(), IDENTITY_BALANCE_BLOB_LEN);

        let unavailable = identity_balance_blob(&ShieldedIdentityBalanceFFI {
            state: ShieldedIdentityBalanceStateFFI::Unavailable,
            account: 7,
            credits: 0,
        });
        assert_eq!(unavailable[0], 1);
        assert_eq!(
            identity_balance_blob(&ShieldedIdentityBalanceFFI::default()),
            vec![0; IDENTITY_BALANCE_BLOB_LEN],
        );
    }

    /// The bytes `decodeReceivedShieldedPayments` reads on the Kotlin side
    /// (`ReceivedShieldedPaymentsTest`).
    #[test]
    fn should_lay_out_received_payments_as_the_jvm_reads_them() {
        let received = ReceivedShieldedPaymentsFFI {
            lone_transfer_fee: 5,
            movable_credits: 6,
            unspent_from_contacts: 7,
            is_established: true,
            is_every_contact_known: true,
            ..ReceivedShieldedPaymentsFFI::EMPTY
        };
        let payment = ReceivedShieldedPaymentFFI {
            note_commitment: [0xC1; 32],
            paid_to: PaidShieldedAddressFFI::OfContact,
            contact_id: [0x22; 32],
            credits: 123_000_000,
            seen_at_height: 77,
            first_seen_ms: 1_700,
            is_spent: true,
            needs_others_to_spend: false,
        };
        let mut expected = vec![1, 0, 1];
        for value in [5u64, 6, 7] {
            expected.extend_from_slice(&value.to_be_bytes());
        }
        expected.extend_from_slice(&1u32.to_be_bytes());
        expected.extend_from_slice(&[0xC1; 32]);
        expected.push(1);
        expected.extend_from_slice(&[0x22; 32]);
        for value in [123_000_000u64, 77, 1_700] {
            expected.extend_from_slice(&value.to_be_bytes());
        }
        expected.extend_from_slice(&[1, 0]);
        assert_eq!(received_payments_blob(&received, &[payment]), expected);

        assert_eq!(received_payments_blob(&received, &[]).len(), 31);
        for (paid_to, tag) in [
            (PaidShieldedAddressFFI::Other, 0),
            (PaidShieldedAddressFFI::OfUnknownContact, 2),
        ] {
            let blob = received_payments_blob(
                &received,
                &[ReceivedShieldedPaymentFFI { paid_to, ..payment }],
            );
            assert_eq!(blob[31 + 32], tag);
        }
    }
}
