//! Register an identity funded from the platform addresses of an account, the
//! wallet choosing the inputs among its P2PQKH addresses as well as its P2PKH
//! ones.

use std::os::raw::c_char;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use platform_wallet::{panicked_payment_class, ManagedIdentity};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::identity_registration_with_signer::{decode_identity_pubkeys, IdentityPubkeyFFI};
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::keep;
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::{with_wait_result, WaitEvidence};

#[cfg(test)]
mod tests;

/// What a host should know after this export panicked.
const PANIC_GUIDANCE: &str = "The registration may have been signed and broadcast and may \
     still execute: do NOT submit it again before the identity's and the addresses' state \
     on Platform is known.";

/// Register a new identity funded by Platform-address balances the wallet
/// picks among the P2PQKH addresses of account `account_index` as well as its
/// P2PKH ones, so that the identity is created holding `amount_credits`. No
/// change output.
///
/// Wraps
/// [`PlatformWallet::register_from_account_addresses_with_p2pqkh_seed`](platform_wallet::PlatformWallet::register_from_account_addresses_with_p2pqkh_seed).
/// As [`platform_wallet_register_identity_with_signer_auto`](crate::platform_wallet_register_identity_with_signer_auto)
/// in the keys, the identity signer and the outputs. `signer_address_handle`
/// signs for the P2PKH addresses; the P2PQKH addresses the wallet holds are
/// signed for in Rust, with keys derived from the wallet's seed, which is
/// read through `mnemonic_resolver_handle` for this call and wiped after it.
///
/// The first input in canonical address order, in which P2PKH addresses sort
/// before P2PQKH ones, pays the fee on top of `amount_credits`: it keeps at
/// least the fee the wallet estimates for the identity's keys at the
/// network's protocol version. The balances are read from Platform.
///
/// The mnemonic is read only when the registration may spend from a P2PQKH
/// address: the account holds one and the network has the address type.
/// While the network is below protocol version 16, which has no P2PQKH
/// addresses, the resolver is not asked and the inputs are chosen among the
/// P2PKH addresses alone, as the `_auto` export chooses them.
///
/// On success `out_identity_id` (32 bytes) and `out_identity_handle` are
/// populated as by the `_auto` export. The wallet has recorded the new
/// balances of the addresses spent from by then: the P2PKH ones reach the
/// host through its persister, the P2PQKH ones are read with
/// `platform_address_wallet_p2pqkh_addresses`.
///
/// Refused with nothing sent, and `payment_delivery` `NotSent`: keys the
/// network does not take, a selection that cannot be made (an account that
/// holds too little is `ErrorUnknown` (99) with the shortfall in the
/// message, the wallet's other selection errors keep their codes), and a
/// mnemonic that is not this wallet's (`ErrorUnknown`). A mnemonic that
/// cannot be read stops the registration as well, before anything is asked
/// of the network, as `ErrorWalletOperation` (6) with `Unknown`, as every
/// failure at that boundary. Malformed key rows are
/// `ErrorInvalidParameter`, before the mnemonic is read. A panic is
/// `ErrorTransactionBroadcastUnconfirmed` (20), `MaybeSent`: it may have
/// come after the broadcast.
///
/// All three input handles stay the caller's: this function destroys none.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `identity_pubkeys` must point to `identity_pubkeys_count` valid
///   [`IdentityPubkeyFFI`] rows, each satisfying the contract documented
///   there, for the duration of the call.
/// - `signer_identity_handle` and `signer_address_handle` must be valid,
///   non-destroyed `*mut SignerHandle`s produced by
///   `dash_sdk_signer_create_with_ctx`; the same handle may serve both.
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and stay valid for the duration of
///   the call.
/// - `out_identity_id` and `out_identity_handle` must be writable for the
///   duration of the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account_index: u32,
    amount_credits: u64,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    register_identity_from_account_addresses(
        wallet_handle,
        identity_index,
        identity_pubkeys,
        identity_pubkeys_count,
        signer_identity_handle,
        signer_address_handle,
        mnemonic_resolver_handle,
        account_index,
        amount_credits,
        out_identity_id,
        out_identity_handle,
        &mut WaitEvidence::discard(),
    )
}

/// [`platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver`]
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
pub unsafe extern "C" fn platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account_index: u32,
    amount_credits: u64,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        register_identity_from_account_addresses(
            wallet_handle,
            identity_index,
            identity_pubkeys,
            identity_pubkeys_count,
            signer_identity_handle,
            signer_address_handle,
            mnemonic_resolver_handle,
            account_index,
            amount_credits,
            out_identity_id,
            out_identity_handle,
            evidence,
        )
    })
}

/// Body of
/// [`platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn register_identity_from_account_addresses(
    wallet_handle: Handle,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_identity_handle: *mut SignerHandle,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    account_index: u32,
    amount_credits: u64,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver",
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        // The panic may come after the broadcast: maybe sent, never retried.
        Some(panicked_payment_class()),
        PANIC_GUIDANCE,
        || {
            check_ptr!(identity_pubkeys);
            check_ptr!(signer_identity_handle);
            check_ptr!(signer_address_handle);
            check_ptr!(mnemonic_resolver_handle);
            check_ptr!(out_identity_id);
            check_ptr!(out_identity_handle);
            if identity_pubkeys_count == 0 {
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    "`identity_pubkeys_count` must be >= 1",
                );
            }
            // Blocking on the runtime panics inside a Tokio context (a wallet
            // callback runs on it): refused before anything is read or signed.
            if let Err(result) =
                ensure_not_on_runtime("identity registration from account addresses")
            {
                return result;
            }
            let keys = unwrap_result_or_return!(decode_identity_pubkeys(
                identity_pubkeys,
                identity_pubkeys_count,
            ));

            // Take the wallet out of the registry in a short read, so the
            // registry is not locked while the host signs.
            let wallet = unwrap_option_or_return!(
                PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |w| w.clone())
            );

            // Before the seed is read: a registration that needs none, or is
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

            let placeholder = Identity::V0(IdentityV0 {
                id: Identifier::default(),
                public_keys: keys,
                balance: 0,
                revision: 0,
            });
            // The signer pointers go through `usize` so the future's capture
            // is `Send + 'static`; the caller guarantees the handles outlive
            // this synchronously awaited call.
            let signer_identity_addr = signer_identity_handle as usize;
            let signer_address_addr = signer_address_handle as usize;
            let result = block_on_worker(async move {
                let identity_signer: &VTableSigner =
                    unsafe { &*(signer_identity_addr as *const VTableSigner) };
                let address_signer: &VTableSigner =
                    unsafe { &*(signer_address_addr as *const VTableSigner) };
                wallet
                    .register_from_account_addresses_with_p2pqkh_seed(
                        &placeholder,
                        account_index,
                        amount_credits,
                        identity_index,
                        seed,
                        identity_signer,
                        address_signer,
                        None,
                    )
                    .await
            });
            let identity = keep(evidence, unwrap_result_or_return!(result));
            *out_identity_id = identity.id().to_buffer();
            *out_identity_handle =
                MANAGED_IDENTITY_STORAGE.insert(ManagedIdentity::new(identity, identity_index));
            PlatformWalletFFIResult::ok()
        },
    )
}
