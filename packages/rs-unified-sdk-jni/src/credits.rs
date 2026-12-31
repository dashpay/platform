//! JNI bridge for identity credit movements — transfer, withdraw, and
//! address-input top-up on the platform-wallet `IdentityWallet`.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.CreditsNative`,
//! driven by `org.dashfoundation.dashsdk.credits.IdentityCredits`.
//!
//! ## What lives here
//!
//! Each export is a thin marshaler over a SINGLE `platform-wallet-ffi`
//! entry point (no stitching, per `packages/kotlin-sdk/CLAUDE.md`):
//! - [`platform_wallet_transfer_credits_with_signer`] — identity → identity.
//! - [`platform_wallet_withdraw_credits_with_signer`] — identity → L1 address.
//! - [`platform_wallet_top_up_identity_from_addresses_with_signer`] — top up
//!   any identity, the wallet's own or someone else's, from Platform-address
//!   inputs (ID-06).
//! - [`platform_wallet_top_up_from_addresses_with_signer`] — **deprecated**
//!   managed-only variant of the above: refuses an identity the wallet does
//!   not manage.
//! - [`platform_wallet_top_up_identity_with_funding_signer`] — top up an
//!   existing identity from a **new Core asset lock** (ID-05); this one
//!   takes a `MnemonicResolverHandle` (the Core asset-lock signer) rather
//!   than a plain `SignerHandle`.
//! - [`platform_wallet_top_up_external_identity_with_funding_signer`] — top
//!   up an identity this wallet does not manage from a new Core asset lock;
//!   the lock records the identity it pays.
//! - [`platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`]
//!   — resume a tracked identity top-up lock to the identity it pays (no
//!   identity argument).
//! - [`platform_wallet_assign_identity_top_up_recipient`] — assign the
//!   identity an unassigned unbound top-up lock pays.
//!
//! ## Result convention
//!
//! These entry points return `PlatformWalletFFIResult`, so errors go
//! through the shared [`crate::support::take_pwffi_error`] — the same
//! mapping `identity.rs` / `wallet_manager.rs` use.

#![allow(clippy::missing_safety_doc)]

use std::os::raw::c_void;

use crate::destinations::{credit_destinations, decode_rows, parse_destination_credit_rows};
use crate::support::{
    guard, read_jcstring, take_pwffi_error, throw_handback_failure, throw_sdk_exception,
    JCStringError, HANDBACK_MESSAGE, PWFFI_CODE_OFFSET,
};
use crate::wait_result::{wanted_into, WaitResultOut};
use crate::wallet_manager::asset_lock_built_trampoline;
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jobject, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::core_wallet_types::OutPointFFI;
use platform_wallet_ffi::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_registration::IdentityFundingInputFFI;
use platform_wallet_ffi::identity_transfer::PlatformAddressCreditOutputFFI;
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};

/// Read a required 32-byte id from a Java `byte[]`; throws + returns None
/// on the wrong length or a JNI error.
fn read_id32(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Option<[u8; 32]> {
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} byte[] was null/invalid"));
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

// ── Transfer (identity → identity) ─────────────────────────────────────

/// Transfer `amount` credits from `fromIdentityId` to `toIdentityId`,
/// signed by the identity's transfer-purpose key via `signerHandle`.
///
/// Wraps `platform_wallet_transfer_credits_with_signer_with_wait_result`. No
/// balance is returned by the FFI (the sender's balance refreshes through the
/// persistence changeset). Returns the write's evidence JSON when
/// `wantWaitResult` is set and the wallet wrote it, null otherwise
/// ([`WaitResultOut::to_wallet_jstring`]); throws on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_transferCredits(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    from_identity_id: JByteArray,
    to_identity_id: JByteArray,
    amount: jlong,
    signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        // Reject a non-positive amount at the boundary — a negative jlong
        // would otherwise bit-cast to a huge u64 (and a clamped 0 would
        // post a meaningless 0-credit transition).
        if amount <= 0 {
            throw_sdk_exception(env, 1, "amount must be positive");
            return std::ptr::null_mut();
        }
        let Some(from_id) = read_id32(env, &from_identity_id, "fromIdentityId") else {
            return std::ptr::null_mut();
        };
        let Some(to_id) = read_id32(env, &to_identity_id, "toIdentityId") else {
            return std::ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_transfer_credits_with_signer_with_wait_result(
                wallet_handle as Handle,
                from_id.as_ptr(),
                to_id.as_ptr(),
                amount as u64,
                signer_handle as *mut SignerHandle,
                evidence.slot(want_wait_result),
            )
        };
        if take_pwffi_error(env, result) {
            return std::ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

// ── Withdraw (identity → L1 Dash address) ──────────────────────────────

/// Withdraw `amount` credits from `identityId` to the Base58Check Dash
/// address `toAddress`, signed via `signerHandle`. The Rust side
/// validates the address against the wallet's network. The L1 payout is
/// pooled and broadcast asynchronously (no txid is returned). Returns the
/// write's evidence JSON when `wantWaitResult` is set and the wallet wrote
/// it, null otherwise; throws on error.
///
/// Wraps `platform_wallet_withdraw_credits_with_signer_with_wait_result`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_withdrawCredits(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    amount: jlong,
    to_address: JString,
    signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, std::ptr::null_mut(), |env| {
        // Reject a non-positive amount at the boundary — a negative jlong
        // would otherwise bit-cast to a huge u64 (and a clamped 0 would
        // post a meaningless 0-credit withdrawal).
        if amount <= 0 {
            throw_sdk_exception(env, 1, "amount must be positive");
            return std::ptr::null_mut();
        }
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return std::ptr::null_mut();
        };
        let c_addr = match read_jcstring(env, &to_address) {
            Ok(c) => c,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "toAddress contained an interior NUL");
                return std::ptr::null_mut();
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("toAddress {e}"));
                return std::ptr::null_mut();
            }
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_withdraw_credits_with_signer_with_wait_result(
                wallet_handle as Handle,
                id.as_ptr(),
                amount as u64,
                c_addr.as_ptr(),
                signer_handle as *mut SignerHandle,
                evidence.slot(want_wait_result),
            )
        };
        if take_pwffi_error(env, result) {
            return std::ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

// ── Top up (existing identity ← Platform-address inputs) ───────────────

/// Top up an identity's credit balance from one or more Platform-address
/// inputs, whoever owns the identity (the wallet's or someone else's),
/// signed per-address via `signerHandle` (the platform-address signer).
/// Returns the identity's post-transition credit balance.
///
/// `inputsBlob` layout (big-endian): `u32 rowCount` then per row
/// `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash, u64 credits`.
///
/// Wraps `platform_wallet_top_up_identity_from_addresses_with_signer_with_wait_result`,
/// which fetches the identity from Platform, never adds it to the wallet, and
/// updates the balance of an identity the wallet manages. `waitResultOut` is
/// null, or a `String?[1]` that receives the write's evidence JSON on success
/// ([`WaitResultOut::deliver`]).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpIdentityFromAddresses(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    inputs_blob: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    address_top_up(
        &mut env,
        wallet_handle,
        identity_id,
        inputs_blob,
        signer_handle,
        &wait_result_out,
        |handle, id, inputs, count, signer, balance, slot| unsafe {
            platform_wallet_ffi::platform_wallet_top_up_identity_from_addresses_with_signer_with_wait_result(
                handle, id, inputs, count, signer, balance, slot,
            )
        },
    )
}

/// Top up an identity the wallet manages from one or more Platform-address
/// inputs, signed per-address via `signerHandle` (the platform-address
/// signer). Returns the post-transition credit balance.
///
/// **Deprecated:** use `topUpIdentityFromAddresses`, which tops up any
/// identity; this one refuses an identity the wallet does not manage.
///
/// `inputsBlob` layout as for `topUpIdentityFromAddresses`.
///
/// Wraps the deprecated `platform_wallet_top_up_from_addresses_with_signer`,
/// which hands out no evidence here: its evidence form waits on the bridging
/// rule (`packages/kotlin-sdk/CLAUDE.md`), so this export has no slot.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpFromAddresses(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    inputs_blob: JByteArray,
    signer_handle: jlong,
) -> jlong {
    address_top_up(
        &mut env,
        wallet_handle,
        identity_id,
        inputs_blob,
        signer_handle,
        &JObjectArray::from(JObject::null()),
        |handle, id, inputs, count, signer, balance, _slot| unsafe {
            platform_wallet_ffi::platform_wallet_top_up_from_addresses_with_signer(
                handle, id, inputs, count, signer, balance,
            )
        },
    )
}

/// The marshalling the address top-up bridges share: decode the arguments,
/// call `export` with the evidence slot `wait_result_out` asks for and return
/// the balance it writes, with the evidence delivered, or throw its error.
fn address_top_up(
    env: &mut JNIEnv,
    wallet_handle: jlong,
    identity_id: JByteArray,
    inputs_blob: JByteArray,
    signer_handle: jlong,
    wait_result_out: &JObjectArray,
    export: impl FnOnce(
        Handle,
        *const [u8; 32],
        *const IdentityFundingInputFFI,
        usize,
        *mut SignerHandle,
        *mut u64,
        *mut *mut std::os::raw::c_char,
    ) -> PlatformWalletFFIResult,
) -> jlong {
    guard(env, 0i64, |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        // Zero decoded rows go through: the wallet refuses them as an
        // invalid parameter after its handle and generation checks.
        let Some(inputs) = decode_inputs_blob(env, &inputs_blob) else {
            return 0;
        };
        let Some(wanted) = wanted_into(env, wait_result_out) else {
            return 0;
        };

        let mut out_balance: u64 = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = export(
            wallet_handle as Handle,
            &id as *const [u8; 32],
            inputs.as_ptr(),
            inputs.len(),
            signer_handle as *mut SignerHandle,
            &mut out_balance as *mut u64,
            evidence.slot(wanted),
        );
        if take_pwffi_error(env, result) {
            return 0;
        }
        evidence.deliver(env, wait_result_out);
        out_balance as i64
    })
}

// ── Transfer (identity → Platform addresses) ───────────────────────────

/// Transfer credits from `fromIdentityId` (32 bytes) to one or more
/// Platform-address recipients, signed by the identity's transfer-purpose
/// key via `signerHandle`. Returns the sender's post-transfer credit
/// balance.
///
/// `outputsBlob` layout (big-endian): `u32 rowCount` then per row
/// `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash, u64 credits` — the same
/// row shape `topUpFromAddresses` consumes.
///
/// Wraps `platform_wallet_transfer_credits_to_addresses_with_signer`, which
/// also reconciles any wallet-owned recipient addresses' platform balances
/// from the transfer proof (third-party recipients are skipped).
///
/// The rows name P2PKH or P2SH addresses only, which protocol version 16 no
/// longer credits; [`transferCreditsToAddressesTyped`] takes recipients of
/// any address type.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_transferCreditsToAddresses(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    from_identity_id: JByteArray,
    outputs_blob: JByteArray,
    signer_handle: jlong,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        let Some(from_id) = read_id32(env, &from_identity_id, "fromIdentityId") else {
            return 0;
        };
        let Some(rows) = decode_credit_rows(env, &outputs_blob, "outputsBlob") else {
            return 0;
        };
        if rows.is_empty() {
            throw_sdk_exception(env, 1, "outputsBlob contained no recipients");
            return 0;
        }
        let outputs: Vec<PlatformAddressCreditOutputFFI> = rows
            .into_iter()
            .map(
                |(address_type, hash, credits)| PlatformAddressCreditOutputFFI {
                    address_type,
                    hash,
                    credits,
                },
            )
            .collect();

        let mut out_balance: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_transfer_credits_to_addresses_with_signer(
                wallet_handle as Handle,
                from_id.as_ptr(),
                outputs.as_ptr(),
                outputs.len(),
                signer_handle as *mut SignerHandle,
                &mut out_balance as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        out_balance as i64
    })
}

/// [`transferCreditsToAddresses`] to recipients of any address type.
///
/// `outputsBlob` (big-endian): `u32 rowCount` then per row
/// `u8 addressLen, u8[addressLen] address, u64 credits`, each address the
/// storage bytes of a `PlatformAddress` (21 or 33 bytes). The rows are
/// framed here and decoded by
/// `platform_wallet_transfer_credits_to_addresses_with_signer_typed_with_wait_result`, which
/// refuses a malformed address or one named twice; which address types may
/// be credited is the protocol's decision (from protocol version 16 not a
/// P2PKH or P2SH one), and an empty list is the payment API's to refuse.
/// Returns the sender's post-transfer balance. Calls the `_with_wait_result`
/// form: `waitResultOut` is null, or a `String?[1]` that receives the write's
/// evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_transferCreditsToAddressesTyped(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    from_identity_id: JByteArray,
    outputs_blob: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        let Some(from_id) = read_id32(env, &from_identity_id, "fromIdentityId") else {
            return 0;
        };
        let Some(rows) = decode_rows(
            env,
            &outputs_blob,
            "outputsBlob",
            parse_destination_credit_rows,
        ) else {
            return 0;
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };
        // An empty list goes on as it is: the payment API refuses it.
        // Borrows `rows`, which outlive the blocking call below.
        let outputs = credit_destinations(&rows);

        let mut out_balance: u64 = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_transfer_credits_to_addresses_with_signer_typed_with_wait_result(
                wallet_handle as Handle,
                from_id.as_ptr(),
                outputs.as_ptr(),
                outputs.len(),
                signer_handle as *mut SignerHandle,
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

// ── Top up (existing identity ← new Core asset lock) ───────────────────

/// Resume an interrupted top-up from a tracked Core asset-lock outpoint —
/// or, with `consumeInvitationVoucher = true`, reclaim an unclaimed DIP-13
/// invitation voucher as credits on an existing identity. The flag is
/// forwarded verbatim: Rust core's funding resolver refuses
/// invitation-typed locks on every generic path and consumes them only
/// when the flag is set, so authorization lives below this binding.
/// Generic recovery call sites always pass `false`.
///
/// Wraps `platform_wallet_topup_identity_with_existing_asset_lock_signer_with_wait_result`:
/// `waitResultOut` is null, or a `String?[1]` that receives the write's
/// evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpIdentityWithExistingAssetLock(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    outpoint_txid: JByteArray,
    outpoint_vout: jint,
    identity_id: JByteArray,
    core_signer_handle: jlong,
    consume_invitation_voucher: jboolean,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        let Some(outpoint) = read_outpoint(env, &outpoint_txid, outpoint_vout) else {
            return 0;
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        if core_signer_handle == 0 {
            throw_sdk_exception(env, 1, "coreSignerHandle must be non-zero");
            return 0;
        }
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };
        let mut out_balance = 0u64;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_topup_identity_with_existing_asset_lock_signer_with_wait_result(
                wallet_handle as Handle,
                &outpoint,
                &id,
                core_signer_handle as *mut MnemonicResolverHandle,
                consume_invitation_voucher != 0,
                &mut out_balance,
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

/// Top up an existing identity's credit balance by building and
/// broadcasting a **new Core asset lock** — the same funding mechanism as
/// identity registration (ID-05), distinct from `topUpFromAddresses`
/// (ID-06) which spends already-funded Platform-payment addresses.
///
/// `amountDuffs` is the Dash amount (in duffs) to lock; `accountIndex`
/// selects which BIP44 standard account funds the asset lock.
/// `coreSignerHandle` is the manager's `MnemonicResolverHandle` — the
/// `IdentityTopUp` transition is signed entirely by the asset lock's
/// Core key, so no identity signer is required. Returns the
/// post-transition credit balance.
///
/// Wraps `platform_wallet_top_up_identity_with_funding_signer_with_wait_result`:
/// `waitResultOut` is null, or a `String?[1]` that receives the write's
/// evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpIdentityFromCore(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    amount_duffs: jlong,
    account_index: jint,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        // Reject sign errors at the boundary — a negative amount / index
        // would otherwise bit-cast to a huge unsigned value (and a clamped
        // 0 amount would post a meaningless 0-duff top-up).
        if amount_duffs <= 0 {
            throw_sdk_exception(env, 1, "amountDuffs must be positive");
            return 0;
        }
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return 0;
        }
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };

        let mut out_balance: u64 = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_top_up_identity_with_funding_signer_with_wait_result(
                wallet_handle as Handle,
                &id as *const [u8; 32],
                amount_duffs as u64,
                account_index as u32,
                core_signer_handle as *mut MnemonicResolverHandle,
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

/// Kotlin's `maxFeeDuffs` as the export's ceiling: -1 (`NO_FEE_CEILING`)
/// is `u64::MAX`, no ceiling; another negative value is `None`, refused.
fn fee_ceiling_arg(max_fee_duffs: jlong) -> Option<u64> {
    match max_fee_duffs {
        -1 => Some(u64::MAX),
        fee if fee >= 0 => Some(fee as u64),
        _ => None,
    }
}

/// Top up an identity this wallet does NOT manage by building and
/// broadcasting a new Core asset lock from the wallet's balance. The lock's
/// row records `identityId` before the broadcast, so an interrupted top-up
/// resumes to that identity only (see `resumeTopUpToRecordedRecipient`).
/// Returns the identity's proved post-transition balance.
///
/// `out_outpoint` (a `byte[36]`) receives the built lock's outpoint
/// (`txid[32] ‖ vout_le[4]`, the wire order `TrackedAssetLock` carries) on
/// every outcome, success, error or panic, before any exception is thrown.
/// All zero means nothing was sent and a retry is safe: nothing was built, or
/// the lock was built but removed with its inputs released before it was sent
/// (`ErrorAssetLockAbandonedBeforeSend` (93) with a zeroed outpoint). Non-zero with an error
/// means reconcile or resume that outpoint, never pay again. It is checked
/// before the call, so a malformed one builds nothing.
///
/// Wraps `platform_wallet_top_up_external_identity_with_funding_signer`. Its
/// errors cross unchanged: `ErrorInvalidParameter` below the top-up minimum,
/// `ErrorIdentityNotFound` (7) for an identity Platform does not know, a
/// persistence error when the host does not keep identity recipients, and
/// `ErrorTransactionBroadcastUnconfirmed` (20) when the lock may have been
/// sent or its row may survive: resume that outpoint, never re-send.
/// `max_fee_duffs` is the miner fee ceiling (-1 for none); a lock that would
/// pay more is refused with `ErrorAssetLockFeeAboveCeiling` (94) and a zeroed
/// outpoint.
///
/// `on_asset_lock_built` is a Kotlin `AssetLockBuiltBridge` (or null). Rust
/// calls its `onAssetLockBuilt(byte[36])` at most once, as soon as the lock
/// is built, before its row is stored or it is broadcast, on the SDK's
/// runtime worker thread (the trampoline attaches it as a daemon and clears
/// any exception). It is held as a `GlobalRef` until the call returns.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpExternalIdentityFromCore(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    amount_duffs: jlong,
    max_fee_duffs: jlong,
    account_index: jint,
    core_signer_handle: jlong,
    out_outpoint: JByteArray,
    on_asset_lock_built: JObject,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        // Sign errors only: a negative value would bit-cast to a huge
        // unsigned one. The amount's minimum is the wallet's to enforce.
        if amount_duffs < 0 {
            throw_sdk_exception(env, 1, "amountDuffs must be non-negative");
            return 0;
        }
        let Some(max_fee_duffs) = fee_ceiling_arg(max_fee_duffs) else {
            throw_sdk_exception(
                env,
                1,
                "maxFeeDuffs must be non-negative, or -1 for no ceiling",
            );
            return 0;
        };
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return 0;
        }
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        // Checked before the call so the region write after it cannot fail:
        // a built lock's outpoint must reach Kotlin.
        if out_outpoint.is_null()
            || env
                .get_array_length(&out_outpoint)
                .map_or(true, |len| len != OUTPOINT_LEN as i32)
        {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "outOutpoint must be a non-null byte[36]");
            return 0;
        }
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
                    return 0;
                }
            }
        };
        let (built_fn, built_ctx): (platform_wallet_ffi::AssetLockBuiltFn, *mut c_void) =
            match built_global.as_ref() {
                Some(global) => (
                    Some(asset_lock_built_trampoline),
                    global.as_ref() as *const GlobalRef as *mut c_void,
                ),
                None => (None, std::ptr::null_mut()),
            };
        let mut out_balance: u64 = 0;
        let mut built = OutPointFFI {
            txid: [0; 32],
            vout: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_top_up_external_identity_with_funding_signer(
                wallet_handle as Handle,
                &id,
                amount_duffs as u64,
                max_fee_duffs,
                account_index as u32,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut out_balance,
                &mut built,
                built_fn,
                built_ctx,
            )
        };
        drop(built_global);
        // Before the error is raised: no JNI call may run with an exception
        // pending.
        let mut raw = [0i8; OUTPOINT_LEN];
        for (dst, src) in raw
            .iter_mut()
            .zip(built.txid.iter().chain(&built.vout.to_le_bytes()))
        {
            *dst = *src as i8;
        }
        if env.set_byte_array_region(&out_outpoint, 0, &raw).is_err() {
            // Unreachable after the length check; say a lock may exist so the
            // caller does not re-send.
            let _ = env.exception_clear();
            throw_sdk_exception(
                env,
                PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed as i32
                    + PWFFI_CODE_OFFSET,
                "the top-up's asset lock outpoint could not be returned; do not re-send",
            );
            return 0;
        }
        if take_pwffi_error(env, result) {
            return 0;
        }
        out_balance as i64
    })
}

/// Resume an interrupted identity top-up from a tracked Core outpoint to the
/// identity the lock pays: a bound lock pays the wallet's identity at its
/// registration index, an unbound one the identity its row recorded. The
/// caller names no identity. Returns an `IdentityTopUpNativeResult`
/// (`([BJ)V`) carrying the identity paid and its proved new balance.
///
/// Wraps `platform_wallet_resume_identity_top_up_to_recorded_recipient_signer_with_wait_result`;
/// `ErrorAssetLockRecipientUnknown` (89) means the lock records no identity
/// (assign one with `assignTopUpRecipient` first). `waitResultOut` is null,
/// or a `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_resumeTopUpToRecordedRecipient(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    outpoint_txid: JByteArray,
    outpoint_vout: jint,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jobject {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let Some(outpoint) = read_outpoint(env, &outpoint_txid, outpoint_vout) else {
            return std::ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return std::ptr::null_mut();
        };
        let mut out_identity_id = [0u8; 32];
        let mut out_balance: u64 = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_resume_identity_top_up_to_recorded_recipient_signer_with_wait_result(
                wallet_handle as Handle,
                &outpoint,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut out_identity_id,
                &mut out_balance,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return std::ptr::null_mut();
        }
        let built = env.byte_array_from_slice(&out_identity_id).and_then(|id| {
            env.new_object(
                "org/dashfoundation/dashsdk/ffi/IdentityTopUpNativeResult",
                "([BJ)V",
                &[
                    JValue::Object(id.as_ref()),
                    JValue::Long(out_balance as i64),
                ],
            )
        });
        match built {
            Ok(object) => {
                evidence.deliver(env, &wait_result_out);
                object.into_raw()
            }
            Err(_) => {
                // The top-up already happened; only the result could not be
                // handed back. Thrown with Rust's handback class, through its
                // preallocated fallback under heap pressure, so the host
                // holds the payment rather than funding another. The balance
                // refreshes through persistence.
                throw_handback_failure(
                    env,
                    PlatformWalletFFIResultCode::ErrorSerialization,
                    HANDBACK_MESSAGE,
                );
                std::ptr::null_mut()
            }
        }
    })
}

/// Assign the identity an unassigned unbound identity top-up lock pays, as
/// the user chose it. Wraps `platform_wallet_assign_identity_top_up_recipient`:
/// `ErrorIdentityNotFound` (7) for an identity Platform does not know (nothing
/// assigned), `ErrorAssetLockRecipientMismatch` (61) when the lock already
/// records another identity (the same one again is a no-op), and
/// `ErrorAssetLockConsumptionUnknown` (90) for a lock that records no
/// recipient, whatever its status, unless `acknowledge_unknown_consumption`
/// is set.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_assignTopUpRecipient(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    outpoint_txid: JByteArray,
    outpoint_vout: jint,
    identity_id: JByteArray,
    acknowledge_unknown_consumption: jboolean,
) {
    guard(&mut env, (), |env| {
        let Some(outpoint) = read_outpoint(env, &outpoint_txid, outpoint_vout) else {
            return;
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_assign_identity_top_up_recipient(
                wallet_handle as Handle,
                &outpoint,
                &id,
                acknowledge_unknown_consumption != 0,
            )
        };
        take_pwffi_error(env, result);
    })
}

/// Length of an outpoint as Kotlin carries it: `txid[32] ‖ vout_le[4]`.
const OUTPOINT_LEN: usize = 36;

/// Read a tracked-lock outpoint (32-byte wire-order txid + non-negative vout);
/// throws and returns `None` on a malformed one.
fn read_outpoint(env: &mut JNIEnv, txid: &JByteArray, vout: jint) -> Option<OutPointFFI> {
    let txid = read_id32(env, txid, "outpointTxid")?;
    if vout < 0 {
        throw_sdk_exception(env, 1, "outpointVout must be non-negative");
        return None;
    }
    Some(OutPointFFI {
        txid,
        vout: vout as u32,
    })
}

/// Size of one credit row: `u8 addressType, u8[20] hash, u64 credits`.
const CREDIT_ROW_LEN: usize = 1 + 20 + 8;

/// Parse a credit-rows BLOB into owned `(address_type, hash, credits)`
/// tuples. Layout (big-endian): `u32 rowCount` then per row
/// `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash, u64 credits`. Bytes
/// after the last row are ignored. Fails on a malformed blob or an
/// out-of-range (sign-bit-set) credit amount; `field` names the blob in the
/// error message, which never echoes a hash or amount.
///
/// The one parser for this wire format: [`decode_credit_rows`] wraps it for
/// the JNI exports here and in `identity.rs`, and `wallet_manager.rs` maps its
/// rows into `AddressBalanceEntryFFI` (wallet-signed transfer outputs) and
/// `ExplicitInputFFI` (explicit withdrawal inputs).
pub(crate) fn parse_credit_rows(
    bytes: &[u8],
    field: &str,
) -> Result<Vec<(u8, [u8; 20], u64)>, String> {
    let (count_bytes, body) = bytes
        .split_first_chunk::<4>()
        .ok_or_else(|| format!("{field} truncated (row count)"))?;
    let count = u32::from_be_bytes(*count_bytes) as usize;
    // Reject an impossible row count before allocating: rows are a fixed
    // 29 bytes, so a header claiming more than the remaining payload can
    // hold is malformed. Guards the raw-JNI boundary against a huge
    // `with_capacity` abort on a short/hostile blob.
    if count
        .checked_mul(CREDIT_ROW_LEN)
        .is_none_or(|need| body.len() < need)
    {
        return Err(format!("{field} claims {count} rows but body is too short"));
    }
    let (rows, _) = body.as_chunks::<CREDIT_ROW_LEN>();
    let mut out = Vec::with_capacity(count);
    for (i, row) in rows.iter().take(count).enumerate() {
        // The row is a `[u8; 29]`, so this pattern is irrefutable and binds
        // `hash` as `[u8; 20]`.
        let &[address_type, ref hash @ .., c0, c1, c2, c3, c4, c5, c6, c7] = row;
        let credits = u64::from_be_bytes([c0, c1, c2, c3, c4, c5, c6, c7]);
        // The Kotlin encoder writes this field from a signed long; a set
        // sign bit means a negative amount crossed the boundary — reject
        // rather than treat it as a huge unsigned credit value.
        if credits & (1 << 63) != 0 {
            return Err(format!("{field} row {i} credits amount out of range"));
        }
        out.push((address_type, *hash, credits));
    }
    Ok(out)
}

/// Decode a credit-rows BLOB (see [`parse_credit_rows`]) from a Java
/// `byte[]`. Throws + returns None on a null array, a malformed blob or an
/// out-of-range credit amount. [`field`] names the blob in error messages
/// (`"inputsBlob"` / `"outputsBlob"`).
///
/// Shared by the top-up (ID-06) and transfer-to-addresses (ID-11) credit
/// exports here and the register-from-addresses (ID-08) export in
/// `identity.rs` — every one marshals the same flat row shape that
/// [`IdentityFundingInputFFI`] / [`PlatformAddressCreditOutputFFI`] expose.
pub(crate) fn decode_credit_rows(
    env: &mut JNIEnv,
    arr: &JByteArray,
    field: &str,
) -> Option<Vec<(u8, [u8; 20], u64)>> {
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} was null/invalid"));
            return None;
        }
    };
    match parse_credit_rows(&bytes, field) {
        Ok(rows) => Some(rows),
        Err(msg) => {
            throw_sdk_exception(env, 1, &msg);
            None
        }
    }
}

/// Decode the top-up inputs BLOB into owned [`IdentityFundingInputFFI`]
/// rows (the ID-06 shape). Thin mapper over [`decode_credit_rows`]; the
/// struct is `Copy`, so the returned `Vec` fully owns its rows.
fn decode_inputs_blob(env: &mut JNIEnv, arr: &JByteArray) -> Option<Vec<IdentityFundingInputFFI>> {
    decode_credit_rows(env, arr, "inputsBlob").map(|rows| {
        rows.into_iter()
            .map(|(address_type, hash, credits)| IdentityFundingInputFFI {
                address_type,
                hash,
                credits,
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::fee_ceiling_arg;

    #[test]
    fn should_read_minus_one_as_no_ceiling_and_refuse_other_negatives() {
        assert_eq!(fee_ceiling_arg(-1), Some(u64::MAX));
        assert_eq!(fee_ceiling_arg(0), Some(0));
        assert_eq!(fee_ceiling_arg(22_600), Some(22_600));
        assert_eq!(fee_ceiling_arg(i64::MAX), Some(i64::MAX as u64));
        assert_eq!(fee_ceiling_arg(-2), None);
        assert_eq!(fee_ceiling_arg(i64::MIN), None);
    }
}
