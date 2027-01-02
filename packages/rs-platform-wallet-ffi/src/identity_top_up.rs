//! Identity top-up for an *existing* identity — two funding sources:
//!
//! - [`platform_wallet_top_up_identity_from_addresses_with_signer`] wraps
//!   the composite
//!   [`PlatformWallet::top_up_identity_from_addresses`](platform_wallet::PlatformWallet::top_up_identity_from_addresses),
//!   spending already-funded Platform-payment addresses (driven by an
//!   external `Signer<PlatformAddress>` handle) for any identity, the
//!   wallet's own or someone else's, and reusing the same address-input
//!   shape (`IdentityFundingInputFFI`) the registration FFI exposes. The
//!   deprecated [`platform_wallet_top_up_from_addresses_with_signer`] (the
//!   wallet's own identities only) and
//!   [`platform_wallet_top_up_external_identity_from_addresses_with_signer`]
//!   remain for existing hosts.
//! - [`platform_wallet_top_up_identity_with_funding_signer`] wraps
//!   `IdentityWallet::top_up_identity_with_funding`, building and
//!   broadcasting a **new Core asset lock** (same mechanism as identity
//!   registration), driven by a Core-side `MnemonicResolverHandle`.
//!
//! The address path's top-up state-transitions are signed entirely with
//! the Platform address inputs' private keys (the SDK uses
//! `BalanceTransfer` to credit the existing identity), so that FFI takes a
//! single `SignerHandle` — `signer_address_handle` — used as
//! `Signer<PlatformAddress>`. Neither path needs an identity-key signer
//! (existing identity, no IdentityCreate to sign); the asset-lock path is
//! signed by the lock's Core-side key via the `MnemonicResolver`.
//!
//! On success the function writes the post-transition credit balance
//! back through `out_new_balance`. When the wallet manages the identity its
//! `ManagedIdentity` is updated, and the spent platform-address balances are
//! reconciled, synchronously inside the composite library call; callers can
//! re-read the balance via `ManagedIdentity` once this returns.

use std::os::raw::{c_char, c_void};
use std::ptr;
use std::slice;
use std::sync::{Arc, Mutex};

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use platform_wallet::{panicked_payment_class, AssetLockFunding, PlatformWalletError};
use rs_sdk_ffi::{MnemonicResolverCoreSigner, MnemonicResolverHandle, SignerHandle, VTableSigner};

use crate::asset_lock::{fee_ceiling, AssetLockBuiltCallback, AssetLockBuiltFn};
use crate::check_ptr;
use crate::core_wallet_types::OutPointFFI;
use crate::error::*;
use crate::handle::*;
use crate::identity_registration::IdentityFundingInputFFI;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::{guarded_write, keep, WritePanic};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::{with_wait_result, WaitEvidence};

mod account_addresses;
pub use account_addresses::*;
#[cfg(test)]
mod external_identity_tests;
#[cfg(test)]
mod registry_release_tests;
#[cfg(test)]
mod submission_result_tests;

/// What a host should know after an address top-up export panicked.
const ADDRESS_TOP_UP_PANIC_GUIDANCE: &str = "The top-up may have been signed and broadcast \
     and may still execute: do NOT submit it again. If it was sent, the wallet holds a \
     record of it and looks for its outcome itself; until then a second top-up of this \
     identity is refused.";

/// Top up an identity's credit balance from one or more Platform
/// addresses, whoever owns the identity, using an external `SignerHandle`
/// for the per-address funding signatures.
///
/// Wraps the composite
/// [`PlatformWallet::top_up_identity_from_addresses`](platform_wallet::PlatformWallet::top_up_identity_from_addresses):
/// the identity is fetched from Platform and never added to the wallet's
/// identity manager; when the wallet manages it, its `ManagedIdentity`
/// balance is updated and queued for persistence inside the library call,
/// so a subsequent `ManagedIdentity::balance` read reflects the new value.
/// The spent platform-address balances are reconciled either way. The host
/// does not decide whether the identity is its own.
///
/// On success `out_new_balance` is populated with the identity's
/// post-transition credit balance.
///
/// Before anything is signed or broadcast: an identity Platform does not
/// know is `ErrorIdentityNotFound` (7), a lookup that fails (a transport or
/// proof failure, not Platform's answer) `ErrorIdentityLookupFailed` (80),
/// so it may be retried as it is, and empty or overflowing funding rows
/// `ErrorInvalidParameter`. A wallet removed or re-created since the handle
/// was taken, or while the host signed, is `NotFound` (98), nothing
/// broadcast.
///
/// `ErrorTransactionBroadcastUnconfirmed` (20) means the top-up may have
/// executed or may still execute: its result was not proved, or the call
/// panicked, possibly after signing or broadcast. A result proof counts only
/// when it shows every input address at or past the nonce this top-up was
/// signed with AND the identity balance above the balance the top-up started
/// from, the one in the identity fetched from Platform before signing; any
/// other proof is 20 and nothing is reconciled from it. So is a broadcast an
/// endpoint refused after an earlier dispatch that may have been delivered:
/// the refusal can be that dispatch's effect.
///
/// A refusal by Platform's rules from the first node the top-up reached,
/// with nothing possibly delivered before it, comes back at once, without
/// the result wait: `ErrorUnknown` (99) with the refusal in `consensus_code`,
/// `platform_refusal` set and `payment_delivery` `MaybeSent`. It is that
/// node's word, no proof that the signed top-up was left out of every
/// mempool, and the wallet sends the same bytes again, so the top-up may
/// still execute. An address-nonce refusal comes back the same way: this
/// export never returns `ErrorAddressNonceMismatch` (21).
///
/// After either, the host must not submit the top-up again and
/// keeps it pending. The wallet keeps a record of it and looks for its
/// outcome itself. While that record is open, a second top-up of this
/// identity and any other spend from its input addresses are refused before
/// they are signed (`ErrorUnknown`, classed as not sent, with the pending
/// operation in the message). The record is closed when the outcome is
/// proved, with one exception: when the input nonces are used up and nothing
/// shows after 24 hours whether this top-up used them, it is closed with the
/// outcome unknown and the hold ends. So check the identity's balance before
/// paying again. When it is a second top-up of this identity that ends that
/// wait, that top-up is refused once, before it is signed:
/// `ErrorEarlierOperationUnattributed` (134), with a message that says the
/// earlier top-up may have executed and to check the balance. The same
/// top-up asked again goes ahead. The record lasts only as long as the
/// manager unless the manager was given a pending operation store that
/// keeps it.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `identity_id` must point at a 32-byte identity id buffer for
///   the duration of the call.
/// - `inputs` must point at a valid `[IdentityFundingInputFFI;
///   inputs_count]` array; each row's `hash` is a 20-byte address
///   hash. It may be null when `inputs_count` is 0: no rows is
///   `ErrorInvalidParameter`, refused by the library.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` produced by `dash_sdk_signer_create_with_ctx`.
///   The caller retains ownership; this function does NOT destroy it.
/// - `out_new_balance` must be writable for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_top_up_identity_from_addresses_with_signer(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_top_up_identity_from_addresses_with_signer",
        WritePanic::maybe_sent(ADDRESS_TOP_UP_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            address_top_up(
                wallet_handle,
                identity_id,
                inputs,
                inputs_count,
                signer_address_handle,
                out_new_balance,
                AddressTopUpRoute::AnyIdentity,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_top_up_identity_from_addresses_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_top_up_identity_from_addresses_with_signer_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_top_up_identity_from_addresses_with_signer",
        WritePanic::maybe_sent(ADDRESS_TOP_UP_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            address_top_up(
                wallet_handle,
                identity_id,
                inputs,
                inputs_count,
                signer_address_handle,
                out_new_balance,
                AddressTopUpRoute::AnyIdentity,
                evidence,
            )
        },
    )
}

/// Top up an identity the wallet manages from one or more Platform
/// addresses, using an external `SignerHandle` for the per-address funding
/// signatures.
///
/// **Deprecated:** use
/// [`platform_wallet_top_up_identity_from_addresses_with_signer`], which
/// tops up any identity and updates a managed one's balance the same way.
/// It wraps the deprecated
/// [`PlatformWallet::top_up_from_addresses`](platform_wallet::PlatformWallet::top_up_from_addresses),
/// itself built on the top-up of any identity, and differs from it only in
/// the errors below.
///
/// On success `out_new_balance` is populated with the post-transition
/// credit balance returned by Platform. The Rust-side
/// `ManagedIdentity` for `identity_id` has its balance updated and
/// queued for persistence inside the library call, so a subsequent
/// `ManagedIdentity::balance` read on the same handle reflects the
/// new value without an extra round trip.
///
/// An identity the wallet does not manage is `ErrorIdentityNotFound` (7)
/// before Platform is asked. The identity, and so its balance, is then read
/// from Platform before anything is signed: a failed read is
/// `ErrorIdentityLookupFailed` (80) and no identity from Platform
/// `ErrorIdentityBalanceUnavailable` (58), nothing sent.
///
/// `ErrorTransactionBroadcastUnconfirmed` (20) and the never-returned
/// `ErrorAddressNonceMismatch` (21) read as for
/// [`platform_wallet_top_up_identity_from_addresses_with_signer`]: the host
/// must not submit the top-up again and keeps it pending
/// (dashpay/platform#4270).
///
/// # Safety
/// Same contract as
/// [`platform_wallet_top_up_identity_from_addresses_with_signer`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_top_up_from_addresses_with_signer(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_top_up_from_addresses_with_signer",
        WritePanic::maybe_sent(ADDRESS_TOP_UP_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            address_top_up(
                wallet_handle,
                identity_id,
                inputs,
                inputs_count,
                signer_address_handle,
                out_new_balance,
                AddressTopUpRoute::ManagedOnly,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_top_up_from_addresses_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_top_up_from_addresses_with_signer_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_top_up_from_addresses_with_signer",
        WritePanic::maybe_sent(ADDRESS_TOP_UP_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            address_top_up(
                wallet_handle,
                identity_id,
                inputs,
                inputs_count,
                signer_address_handle,
                out_new_balance,
                AddressTopUpRoute::ManagedOnly,
                evidence,
            )
        },
    )
}

/// Top up an identity this wallet does **not** manage (someone else's)
/// from one or more Platform addresses, using an external `SignerHandle`
/// for the per-address funding signatures.
///
/// **Deprecated:** now the same call as
/// [`platform_wallet_top_up_identity_from_addresses_with_signer`], which
/// tops up any identity, with the same result codes; use that instead.
///
/// The identity is fetched from Platform rather than read from the wallet,
/// is never added to the wallet's identity manager, and the spent
/// platform-address balances are reconciled. Should the wallet manage the
/// identity after all, its balance is updated as well.
///
/// # Safety
/// Same contract as
/// [`platform_wallet_top_up_identity_from_addresses_with_signer`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_top_up_external_identity_from_addresses_with_signer(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_top_up_external_identity_from_addresses_with_signer",
        WritePanic::maybe_sent(ADDRESS_TOP_UP_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            address_top_up(
                wallet_handle,
                identity_id,
                inputs,
                inputs_count,
                signer_address_handle,
                out_new_balance,
                AddressTopUpRoute::AnyIdentity,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_top_up_external_identity_from_addresses_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_top_up_external_identity_from_addresses_with_signer_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_top_up_external_identity_from_addresses_with_signer",
        WritePanic::maybe_sent(ADDRESS_TOP_UP_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            address_top_up(
                wallet_handle,
                identity_id,
                inputs,
                inputs_count,
                signer_address_handle,
                out_new_balance,
                AddressTopUpRoute::AnyIdentity,
                evidence,
            )
        },
    )
}

/// Which library operation an address top-up export hands its arguments to.
#[derive(Clone, Copy)]
enum AddressTopUpRoute {
    /// [`PlatformWallet::top_up_identity_from_addresses`](platform_wallet::PlatformWallet::top_up_identity_from_addresses).
    AnyIdentity,
    /// The deprecated
    /// [`PlatformWallet::top_up_from_addresses`](platform_wallet::PlatformWallet::top_up_from_addresses).
    ManagedOnly,
}

/// The body every address top-up export shares: marshal the arguments, hand
/// them to `route`'s library operation and write its balance out.
///
/// # Safety
/// The safety contract of
/// [`platform_wallet_top_up_identity_from_addresses_with_signer`].
#[allow(clippy::too_many_arguments)]
unsafe fn address_top_up(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
    route: AddressTopUpRoute,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(identity_id);
    check_ptr!(signer_address_handle);
    check_ptr!(out_new_balance);
    let identity_id_bytes: [u8; 32] = *identity_id;
    let identity_id = Identifier::from_bytes(&identity_id_bytes).unwrap_or_default();
    let rows = match funding_rows(inputs, inputs_count) {
        Ok(rows) => rows,
        Err(error) => return error,
    };

    // Round-trip the signer pointer through `usize` so the spawned
    // future's capture is `Send + 'static` (the raw pointer is `!Send`,
    // but `usize` is). The underlying `Inner::Callback { ctx, vtable }`
    // is `Send + Sync` — see the unsafe impls in `rs-sdk-ffi/src/signer.rs`.
    let signer_addr = signer_address_handle as usize;

    // Take the wallet out of the registry in a short read, so the registry
    // is not locked while the host signs.
    let wallet =
        unwrap_option_or_return!(PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |w| w.clone()));
    let result = block_on_worker(async move {
        let address_signer: &VTableSigner = unsafe { &*(signer_addr as *const VTableSigner) };
        // The composite tops up the identity AND reconciles the spent
        // platform-address balances from the proof, so the wallet's
        // displayed balance and next input selection reflect the spend
        // (covering addresses restored from disk that are no longer in
        // a live derived pool).
        match route {
            AddressTopUpRoute::AnyIdentity => {
                wallet
                    .top_up_identity_from_addresses(&identity_id, rows, address_signer, None)
                    .await
            }
            AddressTopUpRoute::ManagedOnly => {
                #[allow(deprecated)]
                let top_up = wallet.top_up_from_addresses(&identity_id, rows, address_signer, None);
                top_up.await
            }
        }
    });
    let new_balance = keep(evidence, unwrap_result_or_return!(result));
    *out_new_balance = new_balance;
    PlatformWalletFFIResult::ok()
}

/// Marshal the address-input rows of an address-funded top-up into the
/// funding rows the library takes; the library sums rows naming the same
/// address and refuses what it cannot act on, no rows at all included.
/// An empty list may be passed as `(NULL, 0)`; a null `inputs` with a
/// nonzero count is `ErrorNullPointer`.
///
/// # Safety
/// `inputs` must point at a valid `[IdentityFundingInputFFI; inputs_count]`
/// array, or be null when `inputs_count` is 0.
unsafe fn funding_rows(
    inputs: *const IdentityFundingInputFFI,
    inputs_count: usize,
) -> Result<Vec<(PlatformAddress, Credits)>, PlatformWalletFFIResult> {
    if inputs_count == 0 {
        return Ok(Vec::new());
    }
    if inputs.is_null() {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorNullPointer,
            "inputs ptr is null",
        ));
    }
    slice::from_raw_parts(inputs, inputs_count)
        .iter()
        .map(|entry| match entry.address_type {
            0 => Ok((PlatformAddress::P2pkh(entry.hash), entry.credits)),
            1 => Ok((PlatformAddress::P2sh(entry.hash), entry.credits)),
            _ => Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "invalid address_type (expected 0 or 1)",
            )),
        })
        .collect()
}

/// Top up an existing identity's credit balance by building and
/// broadcasting a **new Core asset lock** (the same funding mechanism as
/// identity registration), distinct from
/// [`platform_wallet_top_up_from_addresses_with_signer`] which spends
/// already-funded Platform-payment addresses.
///
/// Wraps
/// [`IdentityWallet::top_up_identity_with_funding`](platform_wallet::wallet::identity::network::registration)
/// with [`AssetLockFunding::FromWalletBalance`] — the same L2 orchestrator
/// (funding resolution, IS→CL fallback, asset-lock cleanup) that
/// [`platform_wallet_register_identity_with_funding_signer`] drives for
/// registration. `account_index` addresses the *standard* families: the
/// asset lock POOLS the BIP44 and BIP32 accounts at that index together
/// with every DashPay receiving account (change returns to BIP44). The
/// index does not restrict which DashPay receiving accounts contribute —
/// callers must not present this as an account-scoped funding or privacy
/// choice (matching registration).
///
/// Unlike registration this takes NO identity-key signer: the
/// `IdentityTopUp` state-transition is signed entirely by the asset lock's
/// Core-side key, so only `core_signer_handle` (a
/// `*mut MnemonicResolverHandle`, reusing the Keychain-resolver vtable) is
/// required. On success `out_new_balance` receives the post-transition
/// credit balance Platform returns; the local `ManagedIdentity` balance is
/// updated + queued for persistence inside the library call.
///
/// `amount_duffs` must be at least Platform's top-up minimum, the largest
/// across the protocol versions this build supports
/// ([`min_top_up_duffs`](platform_wallet::wallet::identity::network::min_top_up_duffs)),
/// with room for the SDK's retries; the wallet rejects a smaller amount with
/// `ErrorInvalidParameter`, which names the minimum, before any lock is built.
///
/// Refused with `ErrorUnfinishedAssetLocks` (132) while an unfinished lock of
/// the wallet pays this identity, before anything is built: that top-up may
/// still execute, and then both pay. Resume it with
/// [`crate::platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`],
/// or, after the user agreed to a warning that names those locks, pass each to
/// [`crate::platform_wallet_acknowledge_unfinished_asset_lock`] and call
/// again: a new payment.
///
/// Refused once with `ErrorAssetLockAlreadyConsumed` (24, `NotSent`) when that
/// check finds that Platform has used an earlier lock that paid this identity:
/// the user may be repeating a top-up that went through. The identity's balance
/// is read again first. Show the message; the same call made again goes ahead.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `identity_id` must point at a 32-byte identity id buffer for the
///   duration of the call.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   [`crate::dash_sdk_mnemonic_resolver_create`]. The caller retains
///   ownership; this function does NOT destroy it.
/// - `out_new_balance` must be writable for the duration of the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_top_up_identity_with_funding_signer(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    amount_duffs: u64,
    account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    // A panic must not unwind across this `extern "C"` frame: it can strike after the
    // asset lock reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("funded identity top-up", || {
        platform_wallet_top_up_identity_with_funding_signer_inner(
            wallet_handle,
            identity_id,
            amount_duffs,
            account_index,
            core_signer_handle,
            out_new_balance,
            &mut WaitEvidence::discard(),
        )
    })
}

/// [`platform_wallet_top_up_identity_with_funding_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_top_up_identity_with_funding_signer_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    amount_duffs: u64,
    account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        // A panic must not unwind across this `extern "C"` frame: it can strike after the
        // asset lock reached the wire, so it becomes the ambiguous funding result.
        catch_funding_panic("funded identity top-up", || {
            platform_wallet_top_up_identity_with_funding_signer_inner(
                wallet_handle,
                identity_id,
                amount_duffs,
                account_index,
                core_signer_handle,
                out_new_balance,
                evidence,
            )
        })
    })
}

/// Body of [`platform_wallet_top_up_identity_with_funding_signer`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn platform_wallet_top_up_identity_with_funding_signer_inner(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    amount_duffs: u64,
    account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(identity_id);
    check_ptr!(core_signer_handle);
    check_ptr!(out_new_balance);
    // FFI-safe sentinel before any fallible work, matching the sibling
    // `platform_wallet_topup_identity_with_existing_asset_lock_signer`.
    *out_new_balance = 0;
    // `block_on_worker` cannot block a runtime thread (a host calling from a
    // wallet callback): refused before anything is built.
    if let Err(result) = ensure_not_on_runtime("identity top-up") {
        return result;
    }

    let identity_id_bytes: [u8; 32] = *identity_id;
    let identity_id = Identifier::from_bytes(&identity_id_bytes).unwrap_or_default();

    // Round-trip the handle through `usize` so the spawned future's
    // capture is `Send + 'static` — same pattern as the registration
    // FFI (raw pointers are `!Send`, `usize` isn't).
    let core_signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let wallet_id = wallet.wallet_id();
        // Capture the network the asset-lock signer should derive under,
        // pulled from the wallet (mirrors the registration FFI).
        let network = wallet.sdk().network;
        block_on_worker(async move {
            // SAFETY: see the fn-level safety doc — the handle is pinned
            // alive for the duration of this FFI call.
            let asset_lock_signer = unsafe {
                MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                )
            };
            identity_wallet
                .top_up_identity_with_funding(
                    &identity_id,
                    AssetLockFunding::FromWalletBalance {
                        amount_duffs,
                        account_index,
                        max_fee_duffs: None,
                    },
                    &asset_lock_signer,
                    None,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let new_balance = keep(evidence, unwrap_result_or_return!(result));
    *out_new_balance = new_balance;
    PlatformWalletFFIResult::ok()
}

/// Top up someone else's identity — one this wallet does not manage — by
/// building and broadcasting a new Core asset lock from the wallet's
/// balance. The external counterpart of
/// [`platform_wallet_top_up_identity_with_funding_signer`].
///
/// Wraps
/// `IdentityWallet::top_up_external_identity_with_funding` with
/// `AssetLockFunding::FromWalletBalance`: the identity is fetched from
/// Platform, the lock is funded from the wallet's unbound top-up account and
/// its row records `identity_id` before the broadcast, so an interrupted
/// top-up resumes to this identity only
/// ([`crate::platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`]).
/// No identity is added to the wallet (one the wallet already holds gets its
/// local balance updated). On success
/// `out_new_balance` receives the identity's proved post-transition balance.
///
/// `max_fee_duffs` is the highest Core miner fee the asset lock may pay: the
/// fee the user approved. `u64::MAX` sets no ceiling. A selection that would
/// pay more is refused before anything is tracked or broadcast, with
/// `ErrorAssetLockFeeAboveCeiling` (94) carrying the fee it would pay; the
/// outpoint is then all zero and a new call is safe.
///
/// Errors before anything is built: `ErrorInvalidParameter` for an amount
/// below [`min_top_up_duffs`](platform_wallet::wallet::identity::network::min_top_up_duffs)
/// (the largest top-up minimum across the supported protocol versions, with
/// room for the SDK's retries; the message names it), `ErrorIdentityNotFound` (7) for an identity
/// Platform does not know, and a persistence error when the host's persister
/// does not declare `ASSET_LOCK_IDENTITY_RECIPIENTS` with `ATOMIC_CHANGESETS` and
/// `ASSET_LOCK_FUNDING_INDICES`, and
/// `ErrorIdentityLookupFailed` (80) for a lookup that fails in transport or
/// proof. In every one of these
/// `out_asset_lock_outpoint` is all zero: nothing was built, nothing was
/// paid, and a new call is safe.
///
/// `ErrorUnfinishedAssetLocks` (132) is different, although the outpoint is
/// all zero and this call paid nothing: an unfinished lock of the wallet pays
/// this identity, and that top-up may still execute. Resume it, or, after the
/// user agreed to a warning that names those locks, pass each to
/// [`crate::platform_wallet_acknowledge_unfinished_asset_lock`]. A new call
/// then pays the identity a second time when the earlier top-up executes too.
///
/// `ErrorAssetLockAlreadyConsumed` (24) with an outpoint that is all zero is
/// made once: that check found an earlier lock for this identity used, so the
/// top-up it was built for has most likely gone through. A new call goes ahead
/// and pays again.
///
/// `out_asset_lock_outpoint` receives the outpoint of the lock this call
/// built, on success and on failure alike (a panic included), and is all zero
/// when nothing was built, or when the lock was built but its row could not
/// be stored and was removed with its inputs released before anything was
/// sent (`ErrorAssetLockAbandonedBeforeSend`, 93): then too a new call is
/// safe. The error code alone does not tell a failure
/// before the build from one after it (a failed lookup and a failed Platform
/// submit can share a code); the outpoint does. Once it is non-zero:
///
/// - Do not build a new lock to retry, or the identity may be paid twice.
///   Resume this one with
///   [`crate::platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`],
///   which pays the identity its row records.
/// - `ErrorTransactionBroadcastRejected` (26) means the lock did not go
///   through (it never left the device, or lost an input to another
///   transaction) and was removed, with its inputs released: a new call is
///   safe.
/// - `ErrorTransactionBroadcastUnconfirmed` (20) means the lock may be on the
///   network, or its row may come back after a restart while its inputs stay
///   reserved: do not retry; resume this outpoint (after the next launch if
///   it is not tracked now).
/// - Any other failure: reconcile this outpoint before building a new lock
///   (resume it). A resume answering `ErrorAssetLockNotTracked` (23) means
///   only that the current wallet does not track the outpoint: it does not
///   establish that nothing was sent or paid (a wallet removed and re-created
///   may not have restored the row yet), so it is no reason to pay again.
///
/// `on_asset_lock_built` (optional, `NULL` for none) receives the same
/// outpoint as soon as the lock is built, before its row is stored or it is
/// broadcast. The host can save it to identify an interrupted top-up: if the
/// process dies during the call, `out_asset_lock_outpoint` is never read.
/// The saved outpoint is a key to reconcile, not evidence of a stored lock.
/// After a restart, resume it if the wallet restored its row; an exit before
/// the row commits can leave only the host's record, and a resume answering
/// `ErrorAssetLockNotTracked` (23) alone does not establish that a new
/// payment is safe. The callback must return normally, containing any panic
/// or exception inside itself: one escaping across the C boundary is an ABI
/// violation (see [`AssetLockBuiltFn`]). It follows [`AssetLockBuiltFn`]'s threading contract (synchronous, on the
/// SDK's runtime thread, at most once, no wallet or SDK call from inside it).
/// What happened to the lock is then the call's result, read as for
/// `out_asset_lock_outpoint` above; in particular
/// `ErrorAssetLockAbandonedBeforeSend` (93) means the reported lock was
/// removed before anything was sent (the outpoint output is then all zero),
/// so the host drops its record and a new call is safe.
///
/// # Safety
/// Same contract as [`platform_wallet_top_up_identity_with_funding_signer`],
/// and `out_asset_lock_outpoint` must be writable for the duration of the
/// call. `on_asset_lock_built`, when non-null, and
/// `on_asset_lock_built_context` must stay valid for the duration of the
/// call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_top_up_external_identity_with_funding_signer(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    amount_duffs: u64,
    max_fee_duffs: u64,
    account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
    out_asset_lock_outpoint: *mut OutPointFFI,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
) -> PlatformWalletFFIResult {
    top_up_external_identity_with_funding_signer(
        wallet_handle,
        identity_id,
        amount_duffs,
        max_fee_duffs,
        account_index,
        core_signer_handle,
        out_new_balance,
        out_asset_lock_outpoint,
        on_asset_lock_built,
        on_asset_lock_built_context,
        &mut WaitEvidence::discard(),
    )
}

/// [`platform_wallet_top_up_external_identity_with_funding_signer`]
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
pub unsafe extern "C" fn platform_wallet_top_up_external_identity_with_funding_signer_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    amount_duffs: u64,
    max_fee_duffs: u64,
    account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
    out_asset_lock_outpoint: *mut OutPointFFI,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        top_up_external_identity_with_funding_signer(
            wallet_handle,
            identity_id,
            amount_duffs,
            max_fee_duffs,
            account_index,
            core_signer_handle,
            out_new_balance,
            out_asset_lock_outpoint,
            on_asset_lock_built,
            on_asset_lock_built_context,
            evidence,
        )
    })
}

/// Body of
/// [`platform_wallet_top_up_external_identity_with_funding_signer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn top_up_external_identity_with_funding_signer(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    amount_duffs: u64,
    max_fee_duffs: u64,
    account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
    out_asset_lock_outpoint: *mut OutPointFFI,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_asset_lock_outpoint);
    let host_on_built =
        AssetLockBuiltCallback::new(on_asset_lock_built, on_asset_lock_built_context);
    if identity_id.is_null() {
        // Nothing was built: the outpoint is all zero, as documented.
        *out_asset_lock_outpoint = OutPointFFI {
            txid: [0; 32],
            vout: 0,
        };
    }
    check_ptr!(identity_id);
    // Copied before the outpoint output is cleared: a caller may stage the
    // identity id in that output's buffer.
    let identity_id: [u8; 32] = *identity_id;
    // The whole body runs under `catch_unwind`: a panic (most concretely
    // `block_on_worker`'s `.expect` on a panicking top-up task) must not reach
    // this `extern "C"` frame. It can strike after the lock was broadcast, so
    // the ambiguous broadcast-unconfirmed contract applies.
    report_built_outpoint(out_asset_lock_outpoint, |built| {
        catch_top_up_panic("external identity top-up", || {
            top_up_external_identity_with_funding_signer_inner(
                wallet_handle,
                &identity_id,
                amount_duffs,
                max_fee_duffs,
                account_index,
                core_signer_handle,
                out_new_balance,
                built,
                host_on_built,
                evidence,
            )
        })
    })
}

/// The `on_built` observer of an external top-up: records the outpoint for
/// `out_asset_lock_outpoint`, then reports it to the host's callback, if
/// any. The host callback must return normally; the export's panic handler
/// does not catch a panic or exception escaping the C callback.
fn external_top_up_observer(
    reported: BuiltOutPoint,
    host_on_built: Option<AssetLockBuiltCallback>,
) -> impl Fn(dashcore::OutPoint) + Send + Sync {
    let host_on_built = host_on_built.map(AssetLockBuiltCallback::into_observer);
    move |out_point: dashcore::OutPoint| {
        *reported.lock().unwrap_or_else(|e| e.into_inner()) = Some(out_point);
        if let Some(notify) = &host_on_built {
            notify(out_point);
        }
    }
}

/// The outpoint a funding call's `on_built` observer reported, shared with
/// the export that writes it out once the call returns.
type BuiltOutPoint = Arc<Mutex<Option<dashcore::OutPoint>>>;

/// Zero `out`, run `body` with a slot its `on_built` observer fills, then
/// write the reported outpoint to `out` whatever `body` returned. `body`
/// catches its own panics, so the outpoint of a lock built before one is
/// still written.
///
/// # Safety
/// `out` must be non-null and writable for the duration of the call.
unsafe fn report_built_outpoint(
    out: *mut OutPointFFI,
    body: impl FnOnce(BuiltOutPoint) -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    *out = OutPointFFI {
        txid: [0; 32],
        vout: 0,
    };
    let built = BuiltOutPoint::default();
    let result = body(Arc::clone(&built));
    if let Some(out_point) = *built.lock().unwrap_or_else(|e| e.into_inner()) {
        *out = OutPointFFI::from(&out_point);
    }
    result
}

/// Body of [`platform_wallet_top_up_external_identity_with_funding_signer`],
/// as an ordinary Rust function so a panic unwinds into
/// [`catch_top_up_panic`] instead of across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn top_up_external_identity_with_funding_signer_inner(
    wallet_handle: Handle,
    identity_id: *const [u8; 32],
    amount_duffs: u64,
    max_fee_duffs: u64,
    account_index: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_new_balance: *mut u64,
    built: BuiltOutPoint,
    host_on_built: Option<AssetLockBuiltCallback>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(identity_id);
    check_ptr!(core_signer_handle);
    check_ptr!(out_new_balance);
    *out_new_balance = 0;
    // `block_on_worker` cannot block a runtime thread (a host calling from a
    // wallet callback): refused before anything is built.
    if let Err(result) = ensure_not_on_runtime("external identity top-up") {
        return result;
    }
    let identity_id = Identifier::from(*identity_id);
    let core_signer_addr = core_signer_handle as usize;

    // Read what the call needs out of the registry, then release it before
    // the top-up awaits the network and the host's signer and persister.
    let (identity_wallet, wallet_id, network) = unwrap_option_or_return!(PLATFORM_WALLET_STORAGE
        .with_item(wallet_handle, |wallet| {
            (
                wallet.identity().clone(),
                wallet.wallet_id(),
                wallet.sdk().network,
            )
        }));
    let reported = Arc::clone(&built);
    let result = block_on_worker(async move {
        // SAFETY: see the fn-level safety doc — the handle is pinned alive
        // for the duration of this FFI call.
        let asset_lock_signer = unsafe {
            MnemonicResolverCoreSigner::new(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        // Runs before the lock's row is stored or the lock is broadcast, so
        // the outpoint is recorded, and reported to the host, for every
        // failure after the build.
        let on_built = external_top_up_observer(reported, host_on_built);
        identity_wallet
            .top_up_external_identity_with_funding(
                &identity_id,
                AssetLockFunding::FromWalletBalance {
                    amount_duffs,
                    account_index,
                    max_fee_duffs: fee_ceiling(max_fee_duffs),
                },
                &asset_lock_signer,
                None,
                Some(&on_built),
            )
            .await
    });
    // The evidence of a top-up that succeeded; a failure keeps none.
    let result = result.map(|topped_up| keep(evidence, topped_up));
    finish_external_top_up(result, &built, out_new_balance)
}

/// Turn an external top-up's wallet result into the export's result and new
/// balance, withdrawing the reported outpoint where nothing was sent.
///
/// A lock built and then removed with its inputs released was never sent
/// and cannot be: the outpoint is withdrawn, so the host reads all zero,
/// "nothing was built, a new call is safe", not "reconcile this outpoint".
/// Every other failure keeps the outpoint the build reported.
///
/// # Safety
/// `out_new_balance` must be writable.
unsafe fn finish_external_top_up(
    result: Result<u64, PlatformWalletError>,
    built: &BuiltOutPoint,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    if let Err(PlatformWalletError::AssetLockAbandonedBeforeSend { .. }) = &result {
        *built.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    *out_new_balance = unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}

/// Post-panic guidance for the exports that may have paid an identity
/// top-up. Paired with `ErrorTransactionBroadcastUnconfirmed` in
/// [`catch_top_up_panic`].
const TOP_UP_PANIC_GUIDANCE: &str = "The asset lock may or may not have been broadcast and \
     the top-up may or may not have been submitted — do NOT build a new lock to retry; resume \
     the tracked lock with platform_wallet_resume_identity_top_up_to_recorded_recipient_signer \
     (the outpoint this call reported or resumed; if it reported none, check the wallet's \
     tracked asset locks for one before funding another), or the identity may be paid twice.";

/// [`catch_panic_to_code`] for the exports that fund or resume an identity
/// top-up from a Core asset lock.
///
/// The panic is mapped to
/// [`PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed`], not
/// to a definitive failure: it can strike after the lock reached the wire or
/// after Platform accepted the top-up, so the outcome is ambiguous, and that
/// code's contract (do not retry, the lock stays tracked and resumable) is
/// the conservative one.
pub(crate) fn catch_top_up_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        operation,
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        // The panic may come after the broadcast: maybe sent, never retried.
        Some(panicked_payment_class()),
        TOP_UP_PANIC_GUIDANCE,
        body,
    )
}

#[cfg(test)]
mod top_up_with_funding_guard_tests {
    use super::*;
    use crate::error::PlatformWalletFFIResultCode;

    /// Any amount: every guard under test answers before the minimum check.
    const AMOUNT_DUFFS: u64 = 50_500;

    /// A non-null but never-dereferenced core-signer pointer. Every guard
    /// under test returns before the handle is used, so a dangling pointer
    /// is sufficient (and never unsound here).
    fn dangling_core_signer() -> *mut MnemonicResolverHandle {
        std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr()
    }

    /// A panic inside a top-up export must not unwind into the `extern "C"`
    /// frame. It becomes `ErrorTransactionBroadcastUnconfirmed`, the
    /// ambiguous do-not-retry contract, because it can strike after the lock
    /// was broadcast.
    #[test]
    fn should_map_a_top_up_panic_to_the_broadcast_unconfirmed_contract() {
        let mut result = catch_top_up_panic("external identity top-up", || {
            panic!("tokio worker panicked");
        });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert!(
            message.contains("external identity top-up panicked")
                && message.contains("tokio worker panicked")
                && message.contains("do NOT build a new lock"),
            "{message}"
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    #[test]
    fn rejects_null_identity_id() {
        let mut balance = 0u64;
        let res = unsafe {
            platform_wallet_top_up_identity_with_funding_signer(
                0,
                std::ptr::null(),
                AMOUNT_DUFFS,
                0,
                dangling_core_signer(),
                &mut balance,
            )
        };
        assert_eq!(res.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn rejects_null_core_signer() {
        let id = [0u8; 32];
        let mut balance = 0u64;
        let res = unsafe {
            platform_wallet_top_up_identity_with_funding_signer(
                0,
                &id,
                AMOUNT_DUFFS,
                0,
                std::ptr::null_mut(),
                &mut balance,
            )
        };
        assert_eq!(res.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn rejects_null_out_balance() {
        let id = [0u8; 32];
        let res = unsafe {
            platform_wallet_top_up_identity_with_funding_signer(
                0,
                &id,
                AMOUNT_DUFFS,
                0,
                dangling_core_signer(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(res.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// The external export guards its pointers like the managed one; the
    /// minimum amount is the wallet's check, so an unknown wallet answers
    /// first here.
    #[test]
    fn should_refuse_an_external_top_up_with_a_null_pointer_or_an_unknown_wallet() {
        let id = [0u8; 32];
        let mut balance = 7u64;
        let mut outpoint = OutPointFFI {
            txid: [0xab; 32],
            vout: 9,
        };
        let outpoint_ptr: *mut OutPointFFI = &mut outpoint;
        let call = |identity: *const [u8; 32],
                    signer: *mut MnemonicResolverHandle,
                    out: *mut u64,
                    out_outpoint: *mut OutPointFFI| unsafe {
            platform_wallet_top_up_external_identity_with_funding_signer(
                u64::MAX,
                identity,
                AMOUNT_DUFFS,
                u64::MAX,
                0,
                signer,
                out,
                out_outpoint,
                None,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(
            call(
                std::ptr::null(),
                dangling_core_signer(),
                &mut balance,
                outpoint_ptr,
            )
            .code,
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        assert_eq!(
            (outpoint.txid, outpoint.vout),
            ([0; 32], 0),
            "a null identity id still leaves the outpoint all zero"
        );
        for code in [
            call(&id, std::ptr::null_mut(), &mut balance, outpoint_ptr).code,
            call(
                &id,
                dangling_core_signer(),
                std::ptr::null_mut(),
                outpoint_ptr,
            )
            .code,
            call(
                &id,
                dangling_core_signer(),
                &mut balance,
                std::ptr::null_mut(),
            )
            .code,
        ] {
            assert_eq!(code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        assert_eq!(
            call(&id, dangling_core_signer(), &mut balance, outpoint_ptr).code,
            PlatformWalletFFIResultCode::NotFound
        );
        assert_eq!(
            balance, 0,
            "the out-param is reset before any fallible work"
        );
        assert_eq!(
            (outpoint.txid, outpoint.vout),
            ([0; 32], 0),
            "nothing was built, so the outpoint is all zero"
        );
    }

    /// The export's outpoint after a lock was built and reported, for typed
    /// wallet results through the production conversion: all zero only for
    /// a lock abandoned before it was sent (93); kept for a failed submit (99) and
    /// for an unknown outcome such as a wallet turned over meanwhile (20).
    #[test]
    fn should_withdraw_the_built_outpoint_only_for_a_lock_abandoned_before_send() {
        let built_at = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([0x24; 32]), 1);
        let cases = [
            (
                PlatformWalletError::AssetLockAbandonedBeforeSend {
                    out_point: built_at,
                    reason: "recipient row not durable".into(),
                    retryable: false,
                },
                PlatformWalletFFIResultCode::ErrorAssetLockAbandonedBeforeSend,
                None,
            ),
            (
                PlatformWalletError::Persistence("the Platform submit failed".into()),
                PlatformWalletFFIResultCode::ErrorUnknown,
                Some(built_at),
            ),
            (
                PlatformWalletError::TransactionBroadcastUnconfirmed(
                    "wallet removed meanwhile".into(),
                ),
                PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
                Some(built_at),
            ),
        ];
        for (error, code, reported) in cases {
            let mut out = OutPointFFI {
                txid: [0xab; 32],
                vout: 9,
            };
            let mut balance = 7u64;
            let label = format!("{error:?}");
            let result = unsafe {
                report_built_outpoint(&mut out, |built| {
                    *built.lock().unwrap() = Some(built_at);
                    finish_external_top_up(Err(error), &built, &mut balance)
                })
            };
            assert_eq!(result.code, code, "{label}");
            assert_eq!(
                (out.txid, out.vout),
                reported.map_or(([0; 32], 0), |o| (o.txid.to_byte_array(), o.vout)),
                "{label}"
            );
        }
    }

    /// Appends the reported outpoint to the `Mutex<Vec<[u8; 36]>>` the
    /// context points to.
    unsafe extern "C" fn record_built(context: *mut c_void, out_point_36: *const u8) {
        let received = &*(context as *const Mutex<Vec<[u8; 36]>>);
        let mut bytes = [0u8; 36];
        std::ptr::copy_nonoverlapping(out_point_36, bytes.as_mut_ptr(), 36);
        received.lock().unwrap().push(bytes);
    }

    /// The external top-up's build observer reports the outpoint to the
    /// host's `on_asset_lock_built` as soon as the lock is built, and records
    /// the same outpoint for `out_asset_lock_outpoint`; without a host
    /// callback it only records it.
    #[test]
    fn should_report_the_built_outpoint_to_the_host_callback_and_the_output() {
        let built_at = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([0x42; 32]), 3);
        let received = Mutex::new(Vec::<[u8; 36]>::new());
        let host = AssetLockBuiltCallback::new(
            Some(record_built),
            &received as *const Mutex<Vec<[u8; 36]>> as *mut c_void,
        );

        let reported = BuiltOutPoint::default();
        external_top_up_observer(Arc::clone(&reported), host)(built_at);
        assert_eq!(*reported.lock().unwrap(), Some(built_at));
        assert_eq!(
            received.into_inner().unwrap(),
            vec![crate::asset_lock_persistence::outpoint_to_bytes(&built_at)],
            "the host is told the outpoint at build time"
        );

        let reported = BuiltOutPoint::default();
        external_top_up_observer(Arc::clone(&reported), None)(built_at);
        assert_eq!(*reported.lock().unwrap(), Some(built_at));
    }

    #[test]
    fn should_write_the_built_outpoint_on_failure_and_panic_and_zero_otherwise() {
        let built_at = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([0x42; 32]), 3);
        let mut out = OutPointFFI {
            txid: [0xab; 32],
            vout: 9,
        };

        let result = unsafe {
            report_built_outpoint(&mut out, |_| {
                PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorIdentityNotFound,
                    "nothing built",
                )
            })
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityNotFound
        );
        assert_eq!((out.txid, out.vout), ([0; 32], 0));

        let result = unsafe {
            report_built_outpoint(&mut out, |built| {
                *built.lock().unwrap() = Some(built_at);
                PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorUnknown,
                    "the Platform submit failed after the broadcast",
                )
            })
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
        assert_eq!(dashcore::OutPoint::from(&out), built_at);

        out = OutPointFFI {
            txid: [0; 32],
            vout: 0,
        };
        let mut result = unsafe {
            report_built_outpoint(&mut out, |built| {
                catch_top_up_panic("external identity top-up", || {
                    *built.lock().unwrap() = Some(built_at);
                    panic!("tokio worker panicked");
                })
            })
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        assert_eq!(dashcore::OutPoint::from(&out), built_at);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }
}
