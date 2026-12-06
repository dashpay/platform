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
//!
//! ## Result convention
//!
//! These entry points return `PlatformWalletFFIResult`, so errors go
//! through the shared [`crate::support::take_pwffi_error`] — the same
//! mapping `identity.rs` / `wallet_manager.rs` use.

#![allow(clippy::missing_safety_doc)]

use crate::destinations::{credit_destinations, decode_rows, parse_destination_credit_rows};
use crate::support::{guard, read_jcstring, take_pwffi_error, throw_sdk_exception, JCStringError};
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jint, jlong};
use jni::JNIEnv;
use platform_wallet_ffi::core_wallet_types::OutPointFFI;
use platform_wallet_ffi::error::PlatformWalletFFIResult;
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
/// Wraps `platform_wallet_transfer_credits_with_signer`. No balance is
/// returned by the FFI (the sender's balance refreshes through the
/// persistence changeset); this returns void and throws on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_transferCredits(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    from_identity_id: JByteArray,
    to_identity_id: JByteArray,
    amount: jlong,
    signer_handle: jlong,
) {
    guard(&mut env, (), |env| {
        // Reject a non-positive amount at the boundary — a negative jlong
        // would otherwise bit-cast to a huge u64 (and a clamped 0 would
        // post a meaningless 0-credit transition).
        if amount <= 0 {
            throw_sdk_exception(env, 1, "amount must be positive");
            return;
        }
        let Some(from_id) = read_id32(env, &from_identity_id, "fromIdentityId") else {
            return;
        };
        let Some(to_id) = read_id32(env, &to_identity_id, "toIdentityId") else {
            return;
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_transfer_credits_with_signer(
                wallet_handle as Handle,
                from_id.as_ptr(),
                to_id.as_ptr(),
                amount as u64,
                signer_handle as *mut SignerHandle,
            )
        };
        take_pwffi_error(env, result);
    })
}

// ── Withdraw (identity → L1 Dash address) ──────────────────────────────

/// Withdraw `amount` credits from `identityId` to the Base58Check Dash
/// address `toAddress`, signed via `signerHandle`. The Rust side
/// validates the address against the wallet's network. The L1 payout is
/// pooled and broadcast asynchronously (no txid is returned); this
/// returns void and throws on error.
///
/// Wraps `platform_wallet_withdraw_credits_with_signer`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_withdrawCredits(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    amount: jlong,
    to_address: JString,
    signer_handle: jlong,
) {
    guard(&mut env, (), |env| {
        // Reject a non-positive amount at the boundary — a negative jlong
        // would otherwise bit-cast to a huge u64 (and a clamped 0 would
        // post a meaningless 0-credit withdrawal).
        if amount <= 0 {
            throw_sdk_exception(env, 1, "amount must be positive");
            return;
        }
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return;
        };
        let c_addr = match read_jcstring(env, &to_address) {
            Ok(c) => c,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "toAddress contained an interior NUL");
                return;
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("toAddress {e}"));
                return;
            }
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_withdraw_credits_with_signer(
                wallet_handle as Handle,
                id.as_ptr(),
                amount as u64,
                c_addr.as_ptr(),
                signer_handle as *mut SignerHandle,
            )
        };
        take_pwffi_error(env, result);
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
/// Wraps `platform_wallet_top_up_identity_from_addresses_with_signer`, which
/// fetches the identity from Platform, never adds it to the wallet, and
/// updates the balance of an identity the wallet manages.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpIdentityFromAddresses(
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
        platform_wallet_ffi::platform_wallet_top_up_identity_from_addresses_with_signer,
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
/// Wraps the deprecated `platform_wallet_top_up_from_addresses_with_signer`.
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
        platform_wallet_ffi::platform_wallet_top_up_from_addresses_with_signer,
    )
}

/// The marshalling the address top-up bridges share: decode the arguments,
/// call `export` and return the balance it writes, or throw its error.
fn address_top_up(
    env: &mut JNIEnv,
    wallet_handle: jlong,
    identity_id: JByteArray,
    inputs_blob: JByteArray,
    signer_handle: jlong,
    export: unsafe extern "C" fn(
        Handle,
        *const [u8; 32],
        *const IdentityFundingInputFFI,
        usize,
        *mut SignerHandle,
        *mut u64,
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

        let mut out_balance: u64 = 0;
        let result = unsafe {
            export(
                wallet_handle as Handle,
                &id as *const [u8; 32],
                inputs.as_ptr(),
                inputs.len(),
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
/// `platform_wallet_transfer_credits_to_addresses_with_signer_typed`, which
/// refuses a malformed address or one named twice; which address types may
/// be credited is the protocol's decision (from protocol version 16 not a
/// P2PKH or P2SH one). Returns the sender's post-transfer balance.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_transferCreditsToAddressesTyped(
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
        let Some(rows) = decode_rows(
            env,
            &outputs_blob,
            "outputsBlob",
            parse_destination_credit_rows,
        ) else {
            return 0;
        };
        if rows.is_empty() {
            throw_sdk_exception(env, 1, "outputsBlob contained no recipients");
            return 0;
        }
        // Borrows `rows`, which outlive the blocking call below.
        let outputs = credit_destinations(&rows);

        let mut out_balance: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_transfer_credits_to_addresses_with_signer_typed(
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

// ── Top up (existing identity ← new Core asset lock) ───────────────────

/// Resume an interrupted top-up from a tracked Core asset-lock outpoint —
/// or, with `consumeInvitationVoucher = true`, reclaim an unclaimed DIP-13
/// invitation voucher as credits on an existing identity. The flag is
/// forwarded verbatim: Rust core's funding resolver refuses
/// invitation-typed locks on every generic path and consumes them only
/// when the flag is set, so authorization lives below this binding.
/// Generic recovery call sites always pass `false`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpIdentityWithExistingAssetLock(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    outpoint_txid: JByteArray,
    outpoint_vout: jint,
    identity_id: JByteArray,
    core_signer_handle: jlong,
    consume_invitation_voucher: jboolean,
) -> jlong {
    guard(&mut env, 0i64, |env| {
        let Some(txid) = read_id32(env, &outpoint_txid, "outpointTxid") else {
            return 0;
        };
        if outpoint_vout < 0 {
            throw_sdk_exception(env, 1, "outpointVout must be non-negative");
            return 0;
        }
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        if core_signer_handle == 0 {
            throw_sdk_exception(env, 1, "coreSignerHandle must be non-zero");
            return 0;
        }
        let outpoint = OutPointFFI {
            txid,
            vout: outpoint_vout as u32,
        };
        let mut out_balance = 0u64;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_topup_identity_with_existing_asset_lock_signer(
                wallet_handle as Handle,
                &outpoint,
                &id,
                core_signer_handle as *mut MnemonicResolverHandle,
                consume_invitation_voucher != 0,
                &mut out_balance,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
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
/// Wraps `platform_wallet_top_up_identity_with_funding_signer`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_CreditsNative_topUpIdentityFromCore(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    amount_duffs: jlong,
    account_index: jint,
    core_signer_handle: jlong,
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

        let mut out_balance: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_top_up_identity_with_funding_signer(
                wallet_handle as Handle,
                &id as *const [u8; 32],
                amount_duffs as u64,
                account_index as u32,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut out_balance as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        out_balance as i64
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
