//! FFI bindings for asset lock transaction building.
//!
//! These entry points are signer-driven: the asset-lock build path
//! never sees a raw credit-output private key. Instead the caller
//! supplies a [`MnemonicResolverHandle`] (the same vtable used by
//! `dash_sdk_sign_with_mnemonic_resolver_and_path`); the FFI wraps
//! it in a [`MnemonicResolverCoreSigner`] for the lifetime of the
//! call and returns the credit-output derivation path as a C
//! string. Callers later hand the path back to the same resolver
//! when consuming the asset lock on Platform.

use crate::error::*;
use crate::handle::*;
use crate::runtime::runtime;
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::MnemonicResolverCoreSigner;
use rs_sdk_ffi::MnemonicResolverHandle;
use std::ffi::CString;
use std::os::raw::c_char;

/// Build an asset lock transaction via an external mnemonic resolver.
///
/// Funding is POOLED across `platform_wallet::ASSET_LOCK_FUNDING_SOURCES`:
/// coin selection draws from the union of the BIP44 and BIP32 accounts at
/// `account_index` plus every DashPay contact-receiving account, and change
/// returns to BIP44. A lock therefore no longer needs its whole amount sitting
/// in one account, and the caller no longer has to sweep accounts together
/// first. `account_index` addresses the standard families only; DashPay
/// accounts span their own indices and are pooled in regardless.
///
/// On success:
/// - `out_tx_bytes`/`out_tx_len`: serialized signed transaction
/// - `out_derivation_path`: NUL-terminated C string with the
///   credit-output derivation path (e.g. `m/9'/1'/5'/0'/0'/3'/0'`).
///   Free with `platform_wallet_string_free`.
///
/// Free tx bytes with `asset_lock_manager_free_tx_bytes`.
///
/// `funding_type` 2 (`IdentityTopUpNotBound`) is refused with
/// `ErrorInvalidParameter` (2): an unbound top-up lock pays only the
/// identity its tracked row records, and this export tracks nothing. Build
/// it with `platform_wallet_top_up_external_identity_with_funding_signer`.
///
/// Never refused with `ErrorUnfinishedAssetLocks` (132): the caller decides
/// itself whether an unfinished lock of the wallet may still pay for the same.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   [`crate::dash_sdk_mnemonic_resolver_create`]. The caller retains
///   ownership; this function does NOT destroy it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn asset_lock_manager_build_transaction(
    handle: Handle,
    amount_duffs: u64,
    account_index: u32,
    funding_type: u32,
    identity_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_tx_bytes: *mut *mut u8,
    out_tx_len: *mut usize,
    out_derivation_path: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);
    check_ptr!(out_tx_bytes);
    check_ptr!(out_tx_len);
    check_ptr!(out_derivation_path);

    let option = parse_funding_type(funding_type);
    let funding = unwrap_option_or_return!(option);

    let signer_addr = core_signer_handle as usize;

    let option = ASSET_LOCK_MANAGER_STORAGE.with_item(handle, |manager| {
        let wallet_id = manager.wallet_id();
        let network = manager.network();
        // SAFETY: `signer_addr` came from `core_signer_handle` which
        // the caller pinned alive for this call (see fn-level safety
        // doc). The `MnemonicResolverCoreSigner` lives only on this
        // stack frame and is dropped before the function returns.
        let signer = unsafe {
            MnemonicResolverCoreSigner::new(
                signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        runtime().block_on(manager.build_asset_lock_transaction(
            amount_duffs,
            account_index,
            funding,
            identity_index,
            &signer,
        ))
    });
    let result = unwrap_option_or_return!(option);
    let (tx, path) = unwrap_result_or_return!(result);

    // Every fallible step comes before the first out-param write, so an
    // error leaves nothing allocated for the caller to free.
    let path_c = unwrap_result_or_return!(CString::new(path.to_string()));
    let serialized = dashcore::consensus::serialize(&tx);
    let len = serialized.len();
    let boxed = serialized.into_boxed_slice();

    *out_tx_bytes = Box::into_raw(boxed) as *mut u8;
    *out_tx_len = len;
    *out_derivation_path = path_c.into_raw();

    PlatformWalletFFIResult::ok()
}

/// Build, broadcast, and wait for an asset lock proof via an
/// external mnemonic resolver.
///
/// On success:
/// - `out_proof_bytes`/`out_proof_len`: bincode-encoded AssetLockProof
/// - `out_derivation_path`: NUL-terminated C string with the
///   credit-output derivation path. Free with
///   `platform_wallet_string_free`.
/// - `out_txid`: 32-byte transaction ID
///
/// Free proof bytes with `asset_lock_manager_free_proof_bytes`.
///
/// `funding_type` 2 (`IdentityTopUpNotBound`) is refused with
/// `ErrorInvalidParameter` (2): this export takes no identity for the lock
/// to record, and an unbound top-up lock pays only the identity its row
/// records. Build it with
/// `platform_wallet_top_up_external_identity_with_funding_signer`.
///
/// `funding_type` 3 (`IdentityInvitation`) locks a voucher without an
/// invitation: no invitation record is stored, so it is not among the host's
/// sent invitations. `platform_wallet_create_invitation` creates both.
///
/// Never refused with `ErrorUnfinishedAssetLocks` (132), as the registration
/// and top-up exports are: the caller decides itself whether an unfinished
/// lock of the wallet may still pay for the same.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`. Ownership is retained by the
///   caller.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn asset_lock_manager_create_funded_proof(
    handle: Handle,
    amount_duffs: u64,
    account_index: u32,
    funding_type: u32,
    identity_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_proof_bytes: *mut *mut u8,
    out_proof_len: *mut usize,
    out_derivation_path: *mut *mut c_char,
    out_txid: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    // A panic must not unwind across this `extern "C"` frame: it can strike after the
    // asset lock reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("funded asset-lock proof", || {
        asset_lock_manager_create_funded_proof_inner(
            handle,
            amount_duffs,
            account_index,
            funding_type,
            identity_index,
            core_signer_handle,
            out_proof_bytes,
            out_proof_len,
            out_derivation_path,
            out_txid,
        )
    })
}

/// Body of [`asset_lock_manager_create_funded_proof`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn asset_lock_manager_create_funded_proof_inner(
    handle: Handle,
    amount_duffs: u64,
    account_index: u32,
    funding_type: u32,
    identity_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_proof_bytes: *mut *mut u8,
    out_proof_len: *mut usize,
    out_derivation_path: *mut *mut c_char,
    out_txid: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);
    check_ptr!(out_proof_bytes);
    check_ptr!(out_proof_len);
    check_ptr!(out_derivation_path);
    check_ptr!(out_txid);

    let funding = unwrap_option_or_return!(parse_funding_type(funding_type));

    let signer_addr = core_signer_handle as usize;

    let option = ASSET_LOCK_MANAGER_STORAGE.with_item(handle, |manager| {
        let wallet_id = manager.wallet_id();
        let network = manager.network();
        let signer = unsafe {
            MnemonicResolverCoreSigner::new(
                signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        runtime().block_on(manager.create_funded_asset_lock_proof(
            amount_duffs,
            account_index,
            funding,
            identity_index,
            &signer,
        ))
    });
    let result = unwrap_option_or_return!(option);
    let (proof, path, out_point) = unwrap_result_or_return!(result);

    // The lock is built, broadcast and tracked from here on: a failure to hand
    // the result back is `MaybeSent` and names no lock (the tracked asset-lock
    // list offers it). Both fallible steps run before any
    // out-parameter is written, so a failure leaves nothing for the host to free.
    let bytes = match dpp::bincode::encode_to_vec(&proof, dpp::bincode::config::standard()) {
        Ok(bytes) => bytes,
        Err(e) => return super::lock_handoff_failure(handle, out_point, e.into()),
    };
    let path_c = match CString::new(path.to_string()) {
        Ok(path_c) => path_c,
        Err(e) => return super::lock_handoff_failure(handle, out_point, e.into()),
    };

    let len = bytes.len();
    let boxed = bytes.into_boxed_slice();
    *out_proof_bytes = Box::into_raw(boxed) as *mut u8;
    *out_proof_len = len;
    *out_derivation_path = path_c.into_raw();
    let mut txid_bytes = [0u8; 32];
    txid_bytes.copy_from_slice(&out_point.txid[..]);
    *out_txid = txid_bytes;

    PlatformWalletFFIResult::ok()
}

/// Free transaction bytes.
#[no_mangle]
pub unsafe extern "C" fn asset_lock_manager_free_tx_bytes(bytes: *mut u8, len: usize) {
    if !bytes.is_null() && len > 0 {
        let _ = Box::from_raw(std::ptr::slice_from_raw_parts_mut(bytes, len));
    }
}

/// Free proof bytes.
#[no_mangle]
pub unsafe extern "C" fn asset_lock_manager_free_proof_bytes(bytes: *mut u8, len: usize) {
    if !bytes.is_null() && len > 0 {
        let _ = Box::from_raw(std::ptr::slice_from_raw_parts_mut(bytes, len));
    }
}

/// Parse a u32 funding type tag into the Rust enum.
pub(super) fn parse_funding_type(
    value: u32,
) -> Option<key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType> {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    match value {
        0 => Some(AssetLockFundingType::IdentityRegistration),
        1 => Some(AssetLockFundingType::IdentityTopUp),
        2 => Some(AssetLockFundingType::IdentityTopUpNotBound),
        3 => Some(AssetLockFundingType::IdentityInvitation),
        4 => Some(AssetLockFundingType::AssetLockAddressTopUp),
        5 => Some(AssetLockFundingType::AssetLockShieldedAddressTopUp),
        _ => None,
    }
}
