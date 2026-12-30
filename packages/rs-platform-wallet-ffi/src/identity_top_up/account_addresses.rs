//! Top up an identity from the platform addresses of an account, the wallet
//! choosing the inputs among its P2PQKH addresses as well as its P2PKH ones.

use std::os::raw::c_char;

use dpp::prelude::Identifier;
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle, VTableSigner};

use super::catch_address_top_up_panic;
use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::keep;
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::{with_wait_result, WaitEvidence};

#[cfg(test)]
mod tests;

/// Top up an identity's credit balance by exactly `amount` credits from the
/// Platform addresses of account `account_index`, whoever owns the identity,
/// with the wallet choosing the inputs among the account's P2PQKH addresses
/// as well as its P2PKH ones.
///
/// Wraps
/// [`PlatformWallet::top_up_identity_from_account_addresses_with_p2pqkh_seed`](platform_wallet::PlatformWallet::top_up_identity_from_account_addresses_with_p2pqkh_seed).
/// `signer_address_handle` signs for the P2PKH addresses; the P2PQKH
/// addresses the wallet holds are signed for in Rust, with keys derived from
/// the wallet's seed, which is read through `mnemonic_resolver_handle` for
/// this call and wiped after it.
///
/// The first input in canonical address order, in which P2PKH addresses sort
/// before P2PQKH ones, pays the fee. It keeps `fee_reserve` credits to pay
/// it from, and never less than the fee the network's protocol version
/// requires it to afford, with the archive fee of the top-up's bytes on top.
/// The host names the reserve because the wallet has no estimate of the fee
/// Platform meters for a top-up; what is kept and not charged stays on the
/// address. A reserve below the metered fee leaves a top-up that takes the
/// paying address down to it refused by the network.
///
/// The mnemonic is read only when the top-up may spend from a P2PQKH
/// address: the account holds one and the network has the address type.
/// While the network is below protocol version 16, which has no P2PQKH
/// addresses, the resolver is not asked and the inputs are chosen among the
/// P2PKH addresses alone.
///
/// On success `out_new_balance` holds the identity's credit balance after
/// the top-up. The wallet has recorded the new balances of the addresses
/// spent from by then: the P2PKH ones reach the host through its persister,
/// the P2PQKH ones are read with `platform_address_wallet_p2pqkh_addresses`.
///
/// Refused with nothing sent, and `payment_delivery` `NotSent`: an account
/// that cannot fund `amount` with the fee kept, an amount the protocol
/// refuses, a top-up of more inputs or bytes than one state transition
/// takes, a mnemonic that is not this wallet's, and an earlier top-up of
/// this identity or spend from these addresses whose outcome is not known
/// yet. A mnemonic that cannot be read stops the top-up as well, before
/// anything is asked of the network, with `Unknown`, as every failure at
/// that boundary. An identity Platform does not know is
/// `ErrorIdentityNotFound` (7), a lookup that fails
/// `ErrorIdentityLookupFailed` (80), a wallet removed or re-created since
/// the handle was taken `NotFound` (98).
/// `ErrorTransactionBroadcastUnconfirmed` (20) means the top-up may have
/// executed or may still execute, as on
/// [`platform_wallet_top_up_identity_from_addresses_with_signer`](super::platform_wallet_top_up_identity_from_addresses_with_signer):
/// the host must not submit it again. Nor after Platform's refusal from the
/// first node the top-up reached, which comes back at once as described
/// there: `ErrorUnknown` (99) with `consensus_code`, `platform_refusal` set
/// and `payment_delivery` `MaybeSent`.
///
/// Both input handles stay the caller's: this function destroys neither.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `identity_id` must point at a 32-byte identity id buffer for the
///   duration of the call.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` produced by `dash_sdk_signer_create_with_ctx`.
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and stay valid for the duration of
///   the call.
/// - `out_new_balance` must be writable for the duration of the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    account_index: u32,
    amount: u64,
    fee_reserve: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    top_up_identity_from_account_addresses(
        wallet_handle,
        identity_id,
        account_index,
        amount,
        fee_reserve,
        signer_address_handle,
        mnemonic_resolver_handle,
        out_new_balance,
        &mut WaitEvidence::discard(),
    )
}

/// [`platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    account_index: u32,
    amount: u64,
    fee_reserve: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        top_up_identity_from_account_addresses(
            wallet_handle,
            identity_id,
            account_index,
            amount,
            fee_reserve,
            signer_address_handle,
            mnemonic_resolver_handle,
            out_new_balance,
            evidence,
        )
    })
}

/// Body of
/// [`platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn top_up_identity_from_account_addresses(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    account_index: u32,
    amount: u64,
    fee_reserve: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    catch_address_top_up_panic(
        "platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver",
        || {
            check_ptr!(identity_id);
            check_ptr!(signer_address_handle);
            check_ptr!(mnemonic_resolver_handle);
            check_ptr!(out_new_balance);
            // Blocking on the runtime panics inside a Tokio context (a wallet
            // callback runs on it): refused before anything is read or signed.
            if let Err(result) = ensure_not_on_runtime("identity top-up from account addresses") {
                return result;
            }
            let identity_id = Identifier::from(*identity_id);

            // Take the wallet out of the registry in a short read, so the
            // registry is not locked while the host signs.
            let wallet = unwrap_option_or_return!(
                PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |w| w.clone())
            );

            // Before the seed is read: a top-up that needs none, or is
            // refused, leaves the host's keychain alone.
            let asked = wallet.clone();
            let needed = block_on_worker(async move {
                asked
                    .platform()
                    .identity_funding_needs_p2pqkh_seed(account_index)
                    .await
            });
            let seed = if unwrap_result_or_return!(needed) {
                Some(unwrap_result_or_return!(resolve_seed_from_resolver(
                    mnemonic_resolver_handle,
                    &wallet.wallet_id()
                )))
            } else {
                None
            };

            // The signer pointer goes through `usize` so the future's capture
            // is `Send + 'static`; the caller guarantees the handle outlives
            // this synchronously awaited call.
            let signer_addr = signer_address_handle as usize;
            let result = block_on_worker(async move {
                let address_signer: &VTableSigner =
                    unsafe { &*(signer_addr as *const VTableSigner) };
                wallet
                    .top_up_identity_from_account_addresses_with_p2pqkh_seed(
                        &identity_id,
                        account_index,
                        amount,
                        Some(fee_reserve),
                        seed,
                        address_signer,
                        None,
                    )
                    .await
            });
            *out_new_balance = keep(evidence, unwrap_result_or_return!(result));
            PlatformWalletFFIResult::ok()
        },
    )
}
