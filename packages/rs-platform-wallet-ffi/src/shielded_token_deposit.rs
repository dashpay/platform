//! FFI bindings for the deposits an identity signs into a token's shielded pool
//! (`platform_wallet::wallet::shielded::token_pool_identity`).
//!
//! Rust decides everything: that the network serves the transition, that the
//! token has a pool, whether the identity may mint into it, which key signs,
//! whether the identity holds the credits for the fee, whether an earlier
//! deposit is still unsettled, and when a shielded sync should look for the
//! note. These exports only resolve the
//! handles, call the manager and marshal the result.

use std::ffi::CStr;
use std::os::raw::c_char;

use rs_sdk_ffi::{SignerHandle, VTableSigner};

use platform_wallet::wallet::shielded::CachedOrchardProver;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime, runtime};
use crate::shielded_send::{
    kept_shield_from_identity_result, kept_spend_result, map_spend_result, spend_panic,
};
use crate::types::read_identifier;
use crate::unwrap_result_or_return;
use crate::wait_result::guarded_write;
use rs_sdk_ffi::wait_result::WaitEvidence;
use std::ptr;

/// The operation name the token shield export reports.
pub(crate) const TOKEN_SHIELD_OPERATION: &str = "shielded token shield from identity";

/// The operation name the export buying a token into its pool reports.
pub(crate) const TOKEN_PURCHASE_TO_POOL_OPERATION: &str =
    "shielded token purchase to pool from identity";

/// The operation name the export minting a token into its pool reports.
pub(crate) const TOKEN_MINT_TO_POOL_OPERATION: &str = "shielded token mint to pool from identity";

/// Move tokens from an identity's balance into the token's shielded pool: a
/// batch carrying `TokenTransition::Shield`. `amount` of the token at
/// `token_contract_position` of `data_contract_id` (in the token's smallest
/// unit) leaves `identity_id`'s token balance and becomes one note addressed
/// to `shielded_account`'s default Orchard address. The identity signs with
/// its AUTHENTICATION key at CRITICAL level through `signer_identity_handle`,
/// the same signer its other token transitions use, and pays the fee in
/// credits. No mnemonic resolver is involved: the note is addressed with the
/// account's viewing keys.
///
/// On success `*out_new_token_balance` is the identity's balance of the token
/// that the result proof shows. The note appears in the token pool's balance
/// once a shielded sync finds it; the manager requests that sync.
///
/// Errors follow the other identity-signed shielded exports.
/// `ErrorShieldedSpendUnconfirmed` means the shield may have reached a node
/// and its outcome is unknown. Do not repeat the call on that answer: wait
/// for a shielded sync and read the balances first. Rust keeps a record of
/// the shield, and while its outcome is still unknown it builds a further
/// shield of this token from this identity so that at most one of the two
/// lands. Once a sync has found the first shield's note, a further call is a
/// new shield that moves `amount` again. `ErrorShieldedIdentityDebitPending`
/// means an earlier shield of this token from this identity is unsettled and
/// nothing was built or sent: wait for a shielded sync. A token without a shielded pool and an unreadable
/// token configuration are `ErrorWalletOperation` with Rust's reason in the
/// message. A signer that reports the key unavailable surfaces as
/// `ErrorSigningKeyUnavailable`. On any error `*out_new_token_balance` is not
/// written.
///
/// # Safety
/// - `wallet_id_bytes`, `identity_id` and `data_contract_id` must each point to
///   32 readable bytes.
/// - `signer_identity_handle` must be a valid, non-destroyed `*const SignerHandle`
///   that outlives this call. Both variants of `VTableSigner` sign for an
///   identity: a native one, or a callback one, whose callbacks are invoked
///   from a Rust worker thread.
/// - `out_new_token_balance` must be null or point to writable `u64` storage.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_shield_from_identity(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    out_new_token_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_SHIELD_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_shield_from_identity_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                signer_identity_handle,
                out_new_token_balance,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_shield_from_identity`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition, and its step carries the wait as it came. The proof in
/// that wait shows the state the transition affects, which alone does not prove that this
/// transition executed. A verified receipt of its success, when the node sent one, does: the
/// step's `execution_proved` says which. The wallet keeps the write pending until a shielded
/// sync confirms it either way, as the plain form's success says.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_shield_from_identity_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    out_new_token_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_SHIELD_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_shield_from_identity_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                signer_identity_handle,
                out_new_token_balance,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_token_shield_from_identity`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_shield_from_identity_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    out_new_token_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(identity_id);
    check_ptr!(data_contract_id);
    check_ptr!(signer_identity_handle);

    // Blocking on the runtime may panic inside a Tokio context: refused
    // before anything is built.
    if let Err(result) = ensure_not_on_runtime(TOKEN_SHIELD_OPERATION) {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));

    let Some(purchaser) = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.shielded_token_purchaser_before_dispatch(&wallet_id))
    }) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    let purchaser = match purchaser {
        Ok(purchaser) => purchaser,
        Err(e) => return map_spend_result(Err(e), TOKEN_SHIELD_OPERATION),
    };

    // The signer is borrowed again inside the worker task, which this call
    // waits for.
    let signer_addr = signer_identity_handle as usize;
    let result = block_on_worker(async move {
        // SAFETY: valid for the duration of this synchronously-awaited task
        // per the caller's documented lifetime contract.
        let identity_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let prover = CachedOrchardProver::new();
        purchaser
            .shield_from_identity(
                shielded_account,
                &identity_id,
                &data_contract_id,
                token_contract_position,
                amount,
                identity_signer,
                &prover,
            )
            .await
    });
    kept_shield_from_identity_result(
        evidence,
        result,
        out_new_token_balance,
        TOKEN_SHIELD_OPERATION,
    )
}

/// Buy a token at its direct purchase price straight into the token's
/// shielded pool: a batch carrying `TokenTransition::DirectPurchaseToPool`.
/// `identity_id` pays for `token_count` of the token at
/// `token_contract_position` of `data_contract_id` (in the token's smallest
/// unit) in credits, and the tokens become one note addressed to
/// `shielded_account`'s default Orchard address. The identity's token balance
/// does not change. The identity signs with its AUTHENTICATION key at
/// CRITICAL level through `signer_identity_handle`, the same signer its other
/// token transitions use, and pays the fee in credits as well. No mnemonic
/// resolver is involved: the note is addressed with the account's viewing
/// keys.
///
/// `total_agreed_price` is the most the buyer agrees to pay for the whole
/// count, in credits. It is passed on as given: Platform resolves the price
/// from the token's schedule, charges it when it is no more than the agreed
/// one and refuses the purchase otherwise. Rust requires the identity to hold
/// the agreed price and the fee floor before it proves
/// (`ErrorInsufficientIdentityCredits` otherwise, nothing sent).
///
/// Success means the result proof showed the token's pool; nothing is
/// returned. The note appears in the token pool's balance once a shielded
/// sync finds it; the manager requests that sync.
///
/// Errors follow `platform_wallet_manager_shielded_token_shield_from_identity`.
/// `ErrorShieldedSpendUnconfirmed` means the purchase may have reached a node
/// and its outcome is unknown; a refusal by Platform after the broadcast, a
/// price above the agreed one included, reads the same. The message is what
/// the wait for the result reported: a node's verdict when the wait returned
/// one, otherwise only why the wait failed (a timeout, for one). Do not
/// repeat the call on that answer: wait for a shielded sync, then read the
/// price and the balances first. Rust keeps a record of the purchase, shared with the shields of the
/// same token from the same identity, and while its outcome is still unknown
/// it builds a further deposit so that at most one of the two lands. Once a
/// sync has found the note, a further call is a new purchase that pays again.
/// `ErrorShieldedIdentityDebitPending` means an earlier deposit of this token
/// from this identity is unsettled and nothing was built or sent: wait for a
/// shielded sync. A token without a shielded pool and an unreadable token
/// configuration are `ErrorWalletOperation` with Rust's reason in the
/// message. A signer that reports the key unavailable surfaces as
/// `ErrorSigningKeyUnavailable`.
///
/// # Safety
/// - `wallet_id_bytes`, `identity_id` and `data_contract_id` must each point to
///   32 readable bytes.
/// - `signer_identity_handle` must be a valid, non-destroyed `*const SignerHandle`
///   that outlives this call. Both variants of `VTableSigner` sign for an
///   identity: a native one, or a callback one, whose callbacks are invoked
///   from a Rust worker thread.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_purchase_to_pool_from_identity(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    token_count: u64,
    total_agreed_price: u64,
    signer_identity_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_PURCHASE_TO_POOL_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_purchase_to_pool_from_identity_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_purchase_to_pool_from_identity`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition, and its step carries the wait as it came. The proof in
/// that wait shows the state the transition affects, which alone does not prove that this
/// transition executed. A verified receipt of its success, when the node sent one, does: the
/// step's `execution_proved` says which. The wallet keeps the write pending until a shielded
/// sync confirms it either way, as the plain form's success says.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_purchase_to_pool_from_identity_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    token_count: u64,
    total_agreed_price: u64,
    signer_identity_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_PURCHASE_TO_POOL_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_purchase_to_pool_from_identity_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_token_purchase_to_pool_from_identity`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_purchase_to_pool_from_identity_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    token_count: u64,
    total_agreed_price: u64,
    signer_identity_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(identity_id);
    check_ptr!(data_contract_id);
    check_ptr!(signer_identity_handle);

    // Blocking on the runtime may panic inside a Tokio context: refused
    // before anything is built.
    if let Err(result) = ensure_not_on_runtime(TOKEN_PURCHASE_TO_POOL_OPERATION) {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));

    let Some(purchaser) = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.shielded_token_purchaser_before_dispatch(&wallet_id))
    }) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    let purchaser = match purchaser {
        Ok(purchaser) => purchaser,
        Err(e) => return map_spend_result(Err(e), TOKEN_PURCHASE_TO_POOL_OPERATION),
    };

    // The signer is borrowed again inside the worker task, which this call
    // waits for.
    let signer_addr = signer_identity_handle as usize;
    let result = block_on_worker(async move {
        // SAFETY: valid for the duration of this synchronously-awaited task
        // per the caller's documented lifetime contract.
        let identity_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let prover = CachedOrchardProver::new();
        purchaser
            .purchase_to_pool_from_identity(
                shielded_account,
                &identity_id,
                &data_contract_id,
                token_contract_position,
                token_count,
                total_agreed_price,
                identity_signer,
                &prover,
            )
            .await
    });
    kept_spend_result(evidence, result, TOKEN_PURCHASE_TO_POOL_OPERATION)
}

/// Mint a token straight into its shielded pool: a batch carrying
/// `TokenTransition::MintToPool`. `amount` of the token at
/// `token_contract_position` of `data_contract_id` (in the token's smallest
/// unit) is created as one note addressed to `shielded_account`'s default
/// Orchard address. The tokens are new supply: no balance of `identity_id`
/// changes. The identity signs with its AUTHENTICATION key at CRITICAL level
/// through `signer_identity_handle`, the same signer its other token
/// transitions use, and pays the fee in credits. No mnemonic resolver is
/// involved: the note is addressed with the account's viewing keys.
///
/// The identity mints by itself: this export proposes and co-signs no group
/// action. `public_note` is the mint's optional public note, passed to Rust
/// as given; null or an empty string means none.
///
/// Success means the result proof showed the token's pool, not that the note
/// is there yet: it appears in the token pool's balance once a shielded sync
/// finds it; the manager requests that sync. Nothing is returned.
///
/// Errors follow the token shield export
/// ([`platform_wallet_manager_shielded_token_shield_from_identity`]), whose
/// record of an unsettled deposit this mint shares.
/// `ErrorShieldedSpendUnconfirmed` means the mint may have reached a node and
/// its outcome is unknown; its message carries what the result wait reported,
/// which is a node's reason when Platform refused the mint after the
/// broadcast (the token's maximum supply, a paused token). Do not repeat the
/// call on that answer: wait for a shielded sync and read the balances first.
/// `ErrorShieldedIdentityDebitPending` means an earlier deposit of this token
/// from this identity is unsettled and nothing was built or sent: wait for a
/// shielded sync. `ErrorInsufficientIdentityCredits` means the identity does
/// not hold the fee floor. A token without a shielded pool, an unreadable
/// token configuration, and a token whose configuration does not let this
/// identity mint into the pool by itself (its manual minting rule names
/// someone else or a group, or its mint destination is fixed) are
/// `ErrorWalletOperation` with Rust's reason in the message; nothing was
/// built or sent. A signer that reports the key unavailable surfaces as
/// `ErrorSigningKeyUnavailable`. A `public_note` that is not valid UTF-8 is
/// `ErrorUtf8Conversion`.
///
/// # Safety
/// - `wallet_id_bytes`, `identity_id` and `data_contract_id` must each point to
///   32 readable bytes.
/// - `public_note` must be null or point to a NUL-terminated C string that
///   stays readable for the duration of this call.
/// - `signer_identity_handle` must be a valid, non-destroyed `*const SignerHandle`
///   that outlives this call. Both variants of `VTableSigner` sign for an
///   identity: a native one, or a callback one, whose callbacks are invoked
///   from a Rust worker thread.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_mint_to_pool_from_identity(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    public_note: *const c_char,
    signer_identity_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_MINT_TO_POOL_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_mint_to_pool_from_identity_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                public_note,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_mint_to_pool_from_identity`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The write is one state transition, and its step carries the wait as it came. The proof in
/// that wait shows the state the transition affects, which alone does not prove that this
/// transition executed. A verified receipt of its success, when the node sent one, does: the
/// step's `execution_proved` says which. The wallet keeps the write pending until a shielded
/// sync confirms it either way, as the plain form's success says.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_mint_to_pool_from_identity_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    public_note: *const c_char,
    signer_identity_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_MINT_TO_POOL_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_mint_to_pool_from_identity_body(
                handle,
                wallet_id_bytes,
                shielded_account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                public_note,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_token_mint_to_pool_from_identity`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_mint_to_pool_from_identity_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    shielded_account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    public_note: *const c_char,
    signer_identity_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(identity_id);
    check_ptr!(data_contract_id);
    check_ptr!(signer_identity_handle);
    // Never park a runtime worker on this call.
    if let Err(result) = ensure_not_on_runtime(TOKEN_MINT_TO_POOL_OPERATION) {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));
    // Copied out of the caller's buffer before the worker runs.
    let public_note = if public_note.is_null() {
        None
    } else {
        let note = unwrap_result_or_return!(CStr::from_ptr(public_note).to_str());
        (!note.is_empty()).then(|| note.to_owned())
    };

    let Some(purchaser) = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.shielded_token_purchaser_before_dispatch(&wallet_id))
    }) else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };
    let purchaser = match purchaser {
        Ok(purchaser) => purchaser,
        Err(e) => return map_spend_result(Err(e), TOKEN_MINT_TO_POOL_OPERATION),
    };

    let signer_addr = signer_identity_handle as usize;
    let result = block_on_worker(async move {
        let identity_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        let prover = CachedOrchardProver::new();
        purchaser
            .mint_to_pool_from_identity(
                shielded_account,
                &identity_id,
                &data_contract_id,
                token_contract_position,
                amount,
                public_note,
                identity_signer,
                &prover,
            )
            .await
    });
    kept_spend_result(evidence, result, TOKEN_MINT_TO_POOL_OPERATION)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    /// Call the export with the given pointers, on a handle no manager has.
    unsafe fn shield(
        wallet: *const u8,
        identity: *const u8,
        contract: *const u8,
        signer: *const SignerHandle,
        out: *mut u64,
    ) -> PlatformWalletFFIResult {
        platform_wallet_manager_shielded_token_shield_from_identity(
            Handle::MAX,
            wallet,
            0,
            identity,
            contract,
            0,
            1_000,
            signer,
            out,
        )
    }

    #[test]
    fn should_refuse_null_pointers_and_write_no_balance() {
        let id = [1u8; 32];
        // Never dereferenced: every case below is refused before the signer is used.
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr() as *const SignerHandle;
        let mut out = u64::MAX;

        for (wallet, identity, contract, signer) in [
            (ptr::null(), id.as_ptr(), id.as_ptr(), signer),
            (id.as_ptr(), ptr::null(), id.as_ptr(), signer),
            (id.as_ptr(), id.as_ptr(), ptr::null(), signer),
            (id.as_ptr(), id.as_ptr(), id.as_ptr(), ptr::null()),
        ] {
            let result = unsafe { shield(wallet, identity, contract, signer, &mut out) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        assert_eq!(out, u64::MAX, "nothing is written");
    }

    #[test]
    fn should_answer_an_unknown_manager_and_write_no_balance() {
        let id = [1u8; 32];
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr() as *const SignerHandle;
        let mut out = u64::MAX;

        let result = unsafe { shield(id.as_ptr(), id.as_ptr(), id.as_ptr(), signer, &mut out) };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert_eq!(out, u64::MAX, "nothing is written");
    }

    /// Call the purchase export with the given pointers, on a handle no manager has.
    unsafe fn purchase_to_pool(
        wallet: *const u8,
        identity: *const u8,
        contract: *const u8,
        signer: *const SignerHandle,
    ) -> PlatformWalletFFIResult {
        platform_wallet_manager_shielded_token_purchase_to_pool_from_identity(
            Handle::MAX,
            wallet,
            0,
            identity,
            contract,
            0,
            1_000,
            50_000,
            signer,
        )
    }

    #[test]
    fn should_refuse_null_pointers_of_a_purchase_to_pool() {
        let id = [1u8; 32];
        // Never dereferenced: every case below is refused before the signer is used.
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr() as *const SignerHandle;

        for (wallet, identity, contract, signer) in [
            (ptr::null(), id.as_ptr(), id.as_ptr(), signer),
            (id.as_ptr(), ptr::null(), id.as_ptr(), signer),
            (id.as_ptr(), id.as_ptr(), ptr::null(), signer),
            (id.as_ptr(), id.as_ptr(), id.as_ptr(), ptr::null()),
        ] {
            let result = unsafe { purchase_to_pool(wallet, identity, contract, signer) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }

    #[test]
    fn should_answer_an_unknown_manager_for_a_purchase_to_pool() {
        let id = [1u8; 32];
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr() as *const SignerHandle;

        let result = unsafe { purchase_to_pool(id.as_ptr(), id.as_ptr(), id.as_ptr(), signer) };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
    }

    /// Call the mint export with the given pointers, on a handle no manager has.
    unsafe fn mint_to_pool(
        wallet: *const u8,
        identity: *const u8,
        contract: *const u8,
        note: *const c_char,
        signer: *const SignerHandle,
    ) -> PlatformWalletFFIResult {
        platform_wallet_manager_shielded_token_mint_to_pool_from_identity(
            Handle::MAX,
            wallet,
            0,
            identity,
            contract,
            0,
            1_000,
            note,
            signer,
        )
    }

    #[test]
    fn should_refuse_null_pointers_of_a_mint_to_pool() {
        let id = [1u8; 32];
        // Never dereferenced: every case below is refused before the signer is used.
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr() as *const SignerHandle;

        for (wallet, identity, contract, signer) in [
            (ptr::null(), id.as_ptr(), id.as_ptr(), signer),
            (id.as_ptr(), ptr::null(), id.as_ptr(), signer),
            (id.as_ptr(), id.as_ptr(), ptr::null(), signer),
            (id.as_ptr(), id.as_ptr(), id.as_ptr(), ptr::null()),
        ] {
            let result = unsafe { mint_to_pool(wallet, identity, contract, ptr::null(), signer) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }

    /// The public note is optional: without one, and with one, the call gets as far as the
    /// manager lookup.
    #[test]
    fn should_answer_an_unknown_manager_for_a_mint_to_pool_with_or_without_a_note() {
        let id = [1u8; 32];
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr() as *const SignerHandle;

        for note in [ptr::null(), c"".as_ptr(), c"a public note".as_ptr()] {
            let result =
                unsafe { mint_to_pool(id.as_ptr(), id.as_ptr(), id.as_ptr(), note, signer) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        }
    }

    #[test]
    fn should_refuse_a_public_note_that_is_not_utf8_before_the_manager_lookup() {
        let id = [1u8; 32];
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr() as *const SignerHandle;
        let not_utf8 = [0xFFu8, 0xFE, 0x00];

        let result = unsafe {
            mint_to_pool(
                id.as_ptr(),
                id.as_ptr(),
                id.as_ptr(),
                not_utf8.as_ptr() as *const c_char,
                signer,
            )
        };

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorUtf8Conversion
        );
    }
}
