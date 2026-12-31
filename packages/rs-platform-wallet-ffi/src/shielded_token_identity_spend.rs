//! FFI bindings for the spends of token pool notes an identity signs and pays
//! for (`platform_wallet::wallet::shielded::token_pool_identity_spend`).
//!
//! Rust decides everything: that the network serves the transition, that the
//! token has a pool, which notes are spent and how many one batch carries,
//! which key signs, whether the identity holds the credits for the fee,
//! whether the pool still records the notes' root, how long the notes stay
//! reserved and when a shielded sync should look for the spend. This export
//! only resolves the handles, calls the manager and marshals the result.

use dpp::address_funds::OrchardAddress;
use platform_wallet::wallet::shielded::CachedOrchardProver;
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::runtime::{block_on_worker, ensure_not_on_runtime, runtime};
use crate::shielded_send::{kept_token_spend_result, map_spend_result, spend_panic};
use crate::types::read_identifier;
use crate::unwrap_result_or_return;
use crate::wait_result::guarded_write;
use rs_sdk_ffi::wait_result::WaitEvidence;
use std::os::raw::c_char;
use std::ptr;

/// The operation name the identity-paid token transfer export reports.
pub(crate) const TOKEN_TRANSFER_FROM_IDENTITY_OPERATION: &str =
    "shielded token transfer from identity";

/// Send tokens from one Orchard address to another inside the token's
/// shielded pool, with the fee paid by an identity: a batch carrying
/// `TokenTransition::ShieldedTransfer`. `amount` of the token at
/// `token_contract_position` of `data_contract_id` (in the token's smallest
/// unit) leaves `account`'s notes in the token's pool for `recipient_raw_43`,
/// an Orchard address in the same pool; the change returns to the account's
/// default address there. `mnemonic_resolver_handle` supplies the spend
/// authority over the notes, as it does for
/// `platform_wallet_manager_shielded_token_transfer`. `identity_id` signs the
/// batch with its AUTHENTICATION key at CRITICAL level through
/// `signer_identity_handle`, the signer its other token transitions use, and
/// pays the fee in credits. No note of the credit pool is spent and the
/// identity's token balance does not change.
///
/// Success means the nullifiers of the spent token notes were proved spent.
/// That proof does not bind this transfer: another spend of the same notes
/// leaves the same evidence, so it is not a receipt for the recipient. The
/// notes stay reserved, and the token pool's balance shows them as pending,
/// until a shielded sync has seen them spent; the manager requests that sync.
/// No shielded activity entry is written.
///
/// Errors follow the other shielded token exports.
/// `ErrorShieldedSpendUnconfirmed` means the transfer may have reached a node
/// and its outcome is unknown: its notes stay reserved until a shielded sync
/// has seen them spent or has shown that the transfer can no longer execute,
/// so do not repeat the call before the reserved amount has settled. Every
/// other error was raised before anything was sent and holds no note: a
/// malformed recipient is `ErrorInvalidParameter`; an amount the free notes
/// do not cover is `ErrorWalletOperation`, with the available and required
/// amounts in the message; one needing more notes than a batch carries is
/// `ErrorShieldedSpendTooManyNotes`; an identity short of the credits
/// Platform asks for is `ErrorInsufficientIdentityCredits`; notes whose root
/// the pool does not record ask for a shielded sync first; a token without a
/// shielded pool and an unreadable token configuration are
/// `ErrorWalletOperation` with Rust's reason in the message. A signer that
/// reports the key unavailable surfaces as `ErrorSigningKeyUnavailable`.
///
/// Blocks the calling thread for the proof, the broadcast and the result
/// wait; never call it from a thread of the Rust runtime.
///
/// # Safety
/// - `wallet_id_bytes`, `identity_id` and `data_contract_id` must each point to
///   32 readable bytes, and `recipient_raw_43` to 43.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` that outlives this call. The mnemonic is
///   read into a buffer that is wiped, and the seed derived from it is wiped
///   when the call returns.
/// - `signer_identity_handle` must be a valid, non-destroyed `*const SignerHandle`
///   that outlives this call. Both variants of `VTableSigner` sign for an
///   identity: a native one, or a callback one, whose callbacks are invoked
///   from a Rust worker thread.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_transfer_from_identity(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_raw_43: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_TRANSFER_FROM_IDENTITY_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_transfer_from_identity_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                recipient_raw_43,
                amount,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_transfer_from_identity`]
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
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_transfer_from_identity_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_raw_43: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_TRANSFER_FROM_IDENTITY_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_transfer_from_identity_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                recipient_raw_43,
                amount,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_token_transfer_from_identity`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_transfer_from_identity_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_raw_43: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(identity_id);
    check_ptr!(data_contract_id);
    check_ptr!(recipient_raw_43);
    check_ptr!(signer_identity_handle);
    // Never park a runtime worker on this call.
    if let Err(result) = ensure_not_on_runtime(TOKEN_TRANSFER_FROM_IDENTITY_OPERATION) {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));
    let mut recipient_bytes = [0u8; 43];
    std::ptr::copy_nonoverlapping(recipient_raw_43, recipient_bytes.as_mut_ptr(), 43);
    let recipient = match OrchardAddress::from_raw_bytes(&recipient_bytes) {
        Ok(recipient) => recipient,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("invalid Orchard recipient address: {e}"),
            );
        }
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
        Err(e) => return map_spend_result(Err(e), TOKEN_TRANSFER_FROM_IDENTITY_OPERATION),
    };

    let seed = match resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id) {
        Ok(seed) => seed,
        Err(result) => return result,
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
            .transfer_from_identity(
                seed.as_ref(),
                account,
                &identity_id,
                &data_contract_id,
                token_contract_position,
                &recipient,
                amount,
                identity_signer,
                &prover,
            )
            .await
    });
    kept_token_spend_result(evidence, TOKEN_TRANSFER_FROM_IDENTITY_OPERATION, result)
}

/// The operation name the identity-paid token unshield export reports.
pub(crate) const TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION: &str =
    "shielded token unshield from identity";

/// Move tokens out of the token's shielded pool into an identity's token
/// balance, with the fee paid by an identity: a batch carrying
/// `TokenTransition::Unshield`. `amount` of the token at
/// `token_contract_position` of `data_contract_id` (in the token's smallest
/// unit) leaves `account`'s notes in the token's pool for
/// `recipient_identity_id`'s token balance; the change returns to the
/// account's default address in the pool. `mnemonic_resolver_handle` supplies
/// the spend authority over the notes, as it does for
/// `platform_wallet_manager_shielded_token_unshield`. `identity_id` signs the
/// batch with its AUTHENTICATION key at CRITICAL level through
/// `signer_identity_handle`, the signer its other token transitions use, and
/// pays the fee in credits. `recipient_identity_id` is any identity, the
/// paying one or another. No note of the credit pool is spent.
///
/// Success means the proof the unshield came back with shows the
/// recipient's token balance. That proof does not bind this unshield: the
/// balance reads the same whatever last changed it. The notes stay reserved,
/// and the token pool's balance shows them as pending, until a shielded sync
/// has seen them spent; the manager requests that sync. No shielded activity
/// entry is written.
///
/// Errors follow
/// `platform_wallet_manager_shielded_token_transfer_from_identity`.
/// `ErrorShieldedSpendUnconfirmed` means the unshield may have reached a node
/// and its outcome is unknown, or Platform refused it after the broadcast (a
/// recipient that does not exist, a paused token): its notes stay reserved
/// until a shielded sync has seen them spent or has shown that the unshield
/// can no longer execute, so do not repeat the call before the reserved
/// amount has settled. Every other error was raised before anything was sent
/// and holds no note; an amount above the most one transition moves out of a
/// token pool is refused with Rust's reason in the message, under the code
/// every spend export gives a refusal it has no code of its own for
/// (`ErrorWalletOperation`).
///
/// Blocks the calling thread for the proof, the broadcast and the result
/// wait; never call it from a thread of the Rust runtime.
///
/// # Safety
/// - `wallet_id_bytes`, `identity_id`, `data_contract_id` and
///   `recipient_identity_id` must each point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` that outlives this call. The mnemonic is
///   read into a buffer that is wiped, and the seed derived from it is wiped
///   when the call returns.
/// - `signer_identity_handle` must be a valid, non-destroyed `*const SignerHandle`
///   that outlives this call. Both variants of `VTableSigner` sign for an
///   identity: a native one, or a callback one, whose callbacks are invoked
///   from a Rust worker thread.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_unshield_from_identity(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_identity_id: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_unshield_from_identity_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                recipient_identity_id,
                amount,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_unshield_from_identity`]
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
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_unshield_from_identity_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_identity_id: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_unshield_from_identity_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                recipient_identity_id,
                amount,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_token_unshield_from_identity`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_unshield_from_identity_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    recipient_identity_id: *const u8,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(identity_id);
    check_ptr!(data_contract_id);
    check_ptr!(recipient_identity_id);
    check_ptr!(signer_identity_handle);
    // Never park a runtime worker on this call.
    if let Err(result) = ensure_not_on_runtime(TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION) {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    let data_contract_id = unwrap_result_or_return!(read_identifier(data_contract_id));
    let recipient_id = unwrap_result_or_return!(read_identifier(recipient_identity_id));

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
        Err(e) => return map_spend_result(Err(e), TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION),
    };

    let seed = match resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id) {
        Ok(seed) => seed,
        Err(result) => return result,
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
            .unshield_from_identity(
                seed.as_ref(),
                account,
                &identity_id,
                &data_contract_id,
                token_contract_position,
                &recipient_id,
                amount,
                identity_signer,
                &prover,
            )
            .await
    });
    kept_token_spend_result(evidence, TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION, result)
}

/// The operation name the token burn from pool export reports.
pub(crate) const TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION: &str =
    "shielded token burn from pool from identity";

/// Destroy tokens held in the token's shielded pool, with the fee paid by
/// the identity that burns: a batch carrying `TokenTransition::BurnFromPool`.
/// `amount` of the token at `token_contract_position` of `data_contract_id`
/// (in the token's smallest unit) leaves `account`'s notes in the token's
/// pool and exists no more: the pool and the token's total supply both fall
/// by it, no balance of any identity changes, and it cannot be undone. The
/// change returns to the account's default address in the pool.
/// `mnemonic_resolver_handle` supplies the spend authority over the notes,
/// as it does for `platform_wallet_manager_shielded_token_transfer`.
/// `identity_id` signs the batch with its AUTHENTICATION key at CRITICAL
/// level through `signer_identity_handle`, the signer its other token
/// transitions use, and pays the fee in credits. It has to be an identity
/// the token's manual burning rule lets burn by itself: no group takes part
/// and no public note is sent. No note of the credit pool is spent.
///
/// Success means the nullifiers of the spent token notes were proved spent.
/// That proof does not bind this burn: another spend of the same notes
/// leaves the same evidence. The notes stay reserved, and the token pool's
/// balance shows them as pending, until a shielded sync has seen them spent;
/// the manager requests that sync. No shielded activity entry is written.
///
/// Errors follow
/// `platform_wallet_manager_shielded_token_transfer_from_identity`.
/// `ErrorShieldedSpendUnconfirmed` means the burn may have reached a node
/// and its outcome is unknown, or Platform refused it after the broadcast (a
/// paused token, a pool holding fewer notes than the token asks for): its
/// notes stay reserved until a shielded sync has seen them spent or has
/// shown that the burn can no longer execute, so do not repeat the call
/// before the reserved amount has settled. Every other error was raised
/// before anything was sent and holds no note; an identity the token's
/// burning rule does not authorize alone, and an amount above the most one
/// transition takes out of a token pool, are refused with Rust's reason in
/// the message, under the code every spend export gives a refusal it has no
/// code of its own for (`ErrorWalletOperation`).
///
/// Blocks the calling thread for the proof, the broadcast and the result
/// wait; never call it from a thread of the Rust runtime.
///
/// # Safety
/// - `wallet_id_bytes`, `identity_id` and `data_contract_id` must each point
///   to 32 readable bytes.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` that outlives this call. The mnemonic is
///   read into a buffer that is wiped, and the seed derived from it is wiped
///   when the call returns.
/// - `signer_identity_handle` must be a valid, non-destroyed `*const SignerHandle`
///   that outlives this call. Both variants of `VTableSigner` sign for an
///   identity: a native one, or a callback one, whose callbacks are invoked
///   from a Rust worker thread.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_burn_from_pool_from_identity(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            shielded_token_burn_from_pool_from_identity_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_shielded_token_burn_from_pool_from_identity`]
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
pub unsafe extern "C" fn platform_wallet_manager_shielded_token_burn_from_pool_from_identity_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            shielded_token_burn_from_pool_from_identity_body(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                account,
                identity_id,
                data_contract_id,
                token_contract_position,
                amount,
                signer_identity_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_shielded_token_burn_from_pool_from_identity`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`,
/// run inside the panic guard of the export that calls it.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn shielded_token_burn_from_pool_from_identity_body(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account: u32,
    identity_id: *const u8,
    data_contract_id: *const u8,
    token_contract_position: u16,
    amount: u64,
    signer_identity_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(identity_id);
    check_ptr!(data_contract_id);
    check_ptr!(signer_identity_handle);
    // Never park a runtime worker on this call.
    if let Err(result) = ensure_not_on_runtime(TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION) {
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
        Err(e) => return map_spend_result(Err(e), TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION),
    };

    let seed = match resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id) {
        Ok(seed) => seed,
        Err(result) => return result,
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
            .burn_from_pool_from_identity(
                seed.as_ref(),
                account,
                &identity_id,
                &data_contract_id,
                token_contract_position,
                amount,
                identity_signer,
                &prover,
            )
            .await
    });
    kept_token_spend_result(
        evidence,
        TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION,
        result,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    /// The pointers of one call: wallet, resolver, identity, contract,
    /// recipient, signer.
    type Pointers = (
        *const u8,
        *mut MnemonicResolverHandle,
        *const u8,
        *const u8,
        *const u8,
        *const SignerHandle,
    );

    /// Call the export with the given pointers, on a handle no manager has.
    unsafe fn transfer(
        (wallet, resolver, identity, contract, recipient, signer): Pointers,
    ) -> PlatformWalletFFIResult {
        platform_wallet_manager_shielded_token_transfer_from_identity(
            Handle::MAX,
            wallet,
            resolver,
            0,
            identity,
            contract,
            0,
            recipient,
            1_000,
            signer,
        )
    }

    /// Handles that are never dereferenced: every case here is refused before
    /// the resolver or the signer is used.
    fn dangling() -> (*mut MnemonicResolverHandle, *const SignerHandle) {
        (
            ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr(),
            ptr::NonNull::<SignerHandle>::dangling().as_ptr() as *const SignerHandle,
        )
    }

    /// The 43 raw bytes of an Orchard address.
    fn orchard_address() -> [u8; 43] {
        use platform_wallet::wallet::shielded::OrchardKeySet;
        let keys = OrchardKeySet::from_seed(&[7u8; 64], dashcore::Network::Testnet, 0)
            .expect("an Orchard keyset");
        keys.default_address.to_raw_address_bytes()
    }

    /// Call the unshield export with the given pointers (the fifth is the
    /// recipient identity), on a handle no manager has.
    unsafe fn unshield(
        (wallet, resolver, identity, contract, recipient, signer): Pointers,
    ) -> PlatformWalletFFIResult {
        platform_wallet_manager_shielded_token_unshield_from_identity(
            Handle::MAX,
            wallet,
            resolver,
            0,
            identity,
            contract,
            0,
            recipient,
            1_000,
            signer,
        )
    }

    #[test]
    fn should_refuse_null_pointers_of_an_unshield_from_identity() {
        let id = [1u8; 32];
        let (resolver, signer) = dangling();
        let p = id.as_ptr();

        for pointers in [
            (ptr::null(), resolver, p, p, p, signer),
            (p, ptr::null_mut(), p, p, p, signer),
            (p, resolver, ptr::null(), p, p, signer),
            (p, resolver, p, ptr::null(), p, signer),
            (p, resolver, p, p, ptr::null(), signer),
            (p, resolver, p, p, p, ptr::null()),
        ] {
            let result = unsafe { unshield(pointers) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }

    #[test]
    fn should_answer_an_unknown_manager_for_an_unshield_from_identity() {
        let id = [1u8; 32];
        let (resolver, signer) = dangling();
        let p = id.as_ptr();

        let result = unsafe { unshield((p, resolver, p, p, p, signer)) };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
    }

    /// Call the burn export with the given pointers (wallet, resolver,
    /// identity, contract, signer), on a handle no manager has.
    unsafe fn burn(
        wallet: *const u8,
        resolver: *mut MnemonicResolverHandle,
        identity: *const u8,
        contract: *const u8,
        signer: *const SignerHandle,
    ) -> PlatformWalletFFIResult {
        platform_wallet_manager_shielded_token_burn_from_pool_from_identity(
            Handle::MAX,
            wallet,
            resolver,
            0,
            identity,
            contract,
            0,
            1_000,
            signer,
        )
    }

    #[test]
    fn should_refuse_null_pointers_of_a_burn_from_pool() {
        let id = [1u8; 32];
        let (resolver, signer) = dangling();
        let p = id.as_ptr();

        for (wallet, resolver, identity, contract, signer) in [
            (ptr::null(), resolver, p, p, signer),
            (p, ptr::null_mut(), p, p, signer),
            (p, resolver, ptr::null(), p, signer),
            (p, resolver, p, ptr::null(), signer),
            (p, resolver, p, p, ptr::null()),
        ] {
            let result = unsafe { burn(wallet, resolver, identity, contract, signer) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }

    #[test]
    fn should_answer_an_unknown_manager_for_a_burn_from_pool() {
        let id = [1u8; 32];
        let (resolver, signer) = dangling();
        let p = id.as_ptr();

        let result = unsafe { burn(p, resolver, p, p, signer) };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
    }

    #[test]
    fn should_refuse_null_pointers_of_a_transfer_from_identity() {
        let id = [1u8; 32];
        let address = [0u8; 43];
        let (resolver, signer) = dangling();
        let (w, i, c, r) = (id.as_ptr(), id.as_ptr(), id.as_ptr(), address.as_ptr());

        for pointers in [
            (ptr::null(), resolver, i, c, r, signer),
            (w, ptr::null_mut(), i, c, r, signer),
            (w, resolver, ptr::null(), c, r, signer),
            (w, resolver, i, ptr::null(), r, signer),
            (w, resolver, i, c, ptr::null(), signer),
            (w, resolver, i, c, r, ptr::null()),
        ] {
            let result = unsafe { transfer(pointers) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }

    #[test]
    fn should_refuse_a_malformed_recipient_before_the_manager_lookup() {
        let id = [1u8; 32];
        // Not a point of the curve.
        let address = [0xFFu8; 43];
        let (resolver, signer) = dangling();

        let result = unsafe {
            transfer((
                id.as_ptr(),
                resolver,
                id.as_ptr(),
                id.as_ptr(),
                address.as_ptr(),
                signer,
            ))
        };

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    #[test]
    fn should_answer_an_unknown_manager_for_a_transfer_from_identity() {
        let id = [1u8; 32];
        let address = orchard_address();
        let (resolver, signer) = dangling();

        let result = unsafe {
            transfer((
                id.as_ptr(),
                resolver,
                id.as_ptr(),
                id.as_ptr(),
                address.as_ptr(),
                signer,
            ))
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
    }
}
