//! FFI bindings for the deposits an identity signs into a token's shielded pool
//! (`platform_wallet::wallet::shielded::token_pool_identity`).
//!
//! Rust decides everything: that the network serves the transition, that the
//! token has a pool, which key signs, whether the identity holds the credits
//! for the fee, whether an earlier deposit is still unsettled, and when a
//! shielded sync should look for the note. These exports only resolve the
//! handles, call the manager and marshal the result.

use rs_sdk_ffi::{SignerHandle, VTableSigner};

use platform_wallet::wallet::shielded::CachedOrchardProver;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime, runtime};
use crate::shielded_send::{catch_spend_panic, map_spend_result};
use crate::types::read_identifier;
use crate::unwrap_result_or_return;

/// The operation name the token shield export reports.
const TOKEN_SHIELD_OPERATION: &str = "shielded token shield from identity";

/// The operation name the export buying a token into its pool reports.
const TOKEN_PURCHASE_TO_POOL_OPERATION: &str = "shielded token purchase to pool from identity";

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
    // A panic in the proving task must not reach this `extern "C"` frame, and the
    // shield may already be recorded or broadcast when it strikes.
    catch_spend_panic(TOKEN_SHIELD_OPERATION, || unsafe {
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
        match result {
            Ok(new_token_balance) => {
                if !out_new_token_balance.is_null() {
                    *out_new_token_balance = new_token_balance;
                }
                PlatformWalletFFIResult::ok()
            }
            Err(e) => map_spend_result(Err(e), TOKEN_SHIELD_OPERATION),
        }
    })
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
    // A panic in the proving task must not reach this `extern "C"` frame, and the
    // purchase may already be recorded or broadcast when it strikes.
    catch_spend_panic(TOKEN_PURCHASE_TO_POOL_OPERATION, || unsafe {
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
        map_spend_result(result, TOKEN_PURCHASE_TO_POOL_OPERATION)
    })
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
}
