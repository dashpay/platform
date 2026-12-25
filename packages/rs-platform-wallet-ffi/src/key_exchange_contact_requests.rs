//! FFI bindings for DashPay's contact requests through a key exchange
//! (`privateContactRequestV2`), the contact requests protocol version 16 adds
//! beside `contactRequest` and `privateContactRequest`.
//!
//! [`platform_wallet_sync_private_contact_requests_v2`] reads the wallet's key
//! exchanges, then the requests written under them. The wallet tracks what it
//! finds as contact requests and contacts
//! (`IdentityWallet::sync_private_contact_requests_v2`): a host reads them
//! where it reads every other one, and what one carries with
//! [`managed_identity_get_private_contact`](crate::managed_identity_get_private_contact).
//!
//! [`platform_wallet_get_contact_request_route`] says how an identity sends a
//! contact request on the network's current DashPay contract, so a host offers
//! the send that works and holds no protocol version of its own. Through a key
//! exchange, [`platform_wallet_manager_send_private_contact_request_v2`] and
//! [`platform_wallet_manager_send_private_contact_request_v2_from_qr`] send
//! one, and [`platform_wallet_manager_accept_contact_request_v2`] accepts a
//! request of any type with one. Each pays from shielded notes, in one payment
//! that also writes the key exchange when the two identities have none, and is
//! built with the `shielded` feature only.

use platform_wallet::{ContactRequestRoute, PrivateContactRequestV2SyncReport};
use rs_sdk_ffi::MnemonicResolverHandle;

use crate::dashpay::{resolver_key_exchange_crypto_provider, ContactRequestHandleArray};
use crate::error::*;
use crate::handle::*;
use crate::key_exchange_secret_store::KeyExchangeSecretStoreHandle;
use crate::key_exchanges::catch_key_exchange_read_panic;
use crate::private_contact_request::{saturating_count, seed_mismatch_result};
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::types::read_identifier;
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};

#[cfg(feature = "shielded")]
use {
    crate::contact_request::CONTACT_REQUEST_STORAGE,
    crate::established_contact::ESTABLISHED_CONTACT_STORAGE,
    crate::identity_keys_from_mnemonic::{
        resolve_seed_from_resolver_classified, ResolveFailureKind,
    },
    crate::shielded_send::{
        catch_spend_panic, map_spend_result, poke_sync_on_unconfirmed,
        resolve_wallet_and_coordinator,
    },
    platform_wallet::wallet::shielded::CachedOrchardProver,
    platform_wallet::AutoAcceptProofSource,
    std::cell::Cell,
    std::ffi::CStr,
    std::os::raw::c_char,
    zeroize::Zeroizing,
};

/// What one read of the contact requests through a key exchange found
/// (`PrivateContactRequestV2SyncReport`). The `u32` counts saturate at
/// `u32::MAX`.
///
/// The read left nothing for a later one when `entries_not_yet`,
/// `entries_not_served`, `identities_waiting_count`,
/// `unpersisted_identity_count` and `identities_replaced_count` are all 0.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrivateContactRequestV2SyncReportFFI {
    /// Entries read, over all pages.
    pub entries_read: u64,
    /// Requests opened and kept, one per identity that kept one, those in the
    /// identity's own direction included. Not the number of requests to show:
    /// that is what the export returns.
    pub requests_opened: u64,
    /// Entries that opened but hold no request the type takes.
    pub requests_rejected: u64,
    /// Entries left for a later read: their exchange is not read yet, or its
    /// secret could not be had (see `wrapping_key_unavailable`).
    pub entries_not_yet: u64,
    /// Entries a page proved to exist that no page served yet (a node behind
    /// the one that counted), over all buckets.
    pub entries_not_served: u64,
    /// The buckets whose pages were read.
    pub buckets_read_count: u32,
    /// Identities that read nothing, because their exchanges were never read to
    /// the end yet, this read's included. Read again.
    pub identities_waiting_count: u32,
    /// Identities with a request the persister did not store: it is not
    /// tracked, and the next read tracks it.
    pub unpersisted_identity_count: u32,
    /// Identities removed, or removed and loaded again, while the read read
    /// for them. Read again.
    pub identities_replaced_count: u32,
    /// Whether an entry, or an exchange one may be under, was left for later
    /// because the host's secure store was locked. Read again once it is
    /// unlocked.
    pub wrapping_key_unavailable: bool,
}

// Expected `PrivateContactRequestV2SyncReportFFI` layout on 64-bit targets:
//
//   0..=7     entries_read                u64
//   8..=15    requests_opened             u64
//   16..=23   requests_rejected           u64
//   24..=31   entries_not_yet             u64
//   32..=39   entries_not_served          u64
//   40..=43   buckets_read_count          u32
//   44..=47   identities_waiting_count    u32
//   48..=51   unpersisted_identity_count  u32
//   52..=55   identities_replaced_count   u32
//   56        wrapping_key_unavailable    bool
//   57..=63   (tail padding to 8)
//
// Total size = 64, alignment = 8 (from the u64s).
const _: [u8; 64] = [0u8; std::mem::size_of::<PrivateContactRequestV2SyncReportFFI>()];
const _: [u8; 8] = [0u8; std::mem::align_of::<PrivateContactRequestV2SyncReportFFI>()];
const _: () =
    assert!(std::mem::offset_of!(PrivateContactRequestV2SyncReportFFI, requests_opened) == 8);
const _: () =
    assert!(std::mem::offset_of!(PrivateContactRequestV2SyncReportFFI, requests_rejected) == 16);
const _: () =
    assert!(std::mem::offset_of!(PrivateContactRequestV2SyncReportFFI, entries_not_yet) == 24);
const _: () =
    assert!(std::mem::offset_of!(PrivateContactRequestV2SyncReportFFI, entries_not_served) == 32);
const _: () =
    assert!(std::mem::offset_of!(PrivateContactRequestV2SyncReportFFI, buckets_read_count) == 40);
const _: () = assert!(
    std::mem::offset_of!(
        PrivateContactRequestV2SyncReportFFI,
        identities_waiting_count
    ) == 44
);
const _: () = assert!(
    std::mem::offset_of!(
        PrivateContactRequestV2SyncReportFFI,
        unpersisted_identity_count
    ) == 48
);
const _: () = assert!(
    std::mem::offset_of!(
        PrivateContactRequestV2SyncReportFFI,
        identities_replaced_count
    ) == 52
);
const _: () = assert!(
    std::mem::offset_of!(
        PrivateContactRequestV2SyncReportFFI,
        wrapping_key_unavailable
    ) == 56
);

impl From<&PrivateContactRequestV2SyncReport> for PrivateContactRequestV2SyncReportFFI {
    fn from(report: &PrivateContactRequestV2SyncReport) -> Self {
        Self {
            entries_read: report.entries_read,
            requests_opened: report.requests_opened,
            requests_rejected: report.requests_rejected,
            entries_not_yet: report.entries_not_yet,
            entries_not_served: report
                .entries_not_served
                .values()
                .fold(0u64, |sum, left| sum.saturating_add(*left)),
            buckets_read_count: saturating_count(report.buckets_read.len()),
            identities_waiting_count: saturating_count(
                report.identities_waiting_for_exchanges.len(),
            ),
            unpersisted_identity_count: saturating_count(report.unpersisted_identities.len()),
            identities_replaced_count: saturating_count(report.identities_replaced.len()),
            wrapping_key_unavailable: report.wrapping_key_unavailable,
        }
    }
}

/// Read DashPay's contact requests through a key exchange for every identity
/// of the wallet, and track them as contact requests and contacts
/// (`IdentityWallet::sync_private_contact_requests_v2`). The wallet reads the
/// key exchanges first, as
/// [`platform_wallet_sync_key_exchanges`](crate::platform_wallet_sync_key_exchanges)
/// does, so a host need not call that before this. When that fails, the
/// requests under the exchanges read before are still read and tracked, and
/// its error is returned. A network before protocol version 16 has none:
/// `ErrorProtocolVersionNotActive`.
///
/// `core_signer_handle` is the wallet-HD resolver signer and `secret_store`
/// the host's secure store, as the key exchange sync takes them. A store that
/// answers locked ends nothing: the requests it would open are left for a
/// later read, and `out_report.wrapping_key_unavailable` says so.
///
/// Writes the requests now tracked that were not before, from a new sender or
/// in place of an older request of theirs, to `out_requests` (release with
/// `platform_wallet_contact_request_handle_array_free`, each handle with
/// `contact_request_destroy`), and what the read did to `out_report`. On an
/// error both are empty, except that neither is written when one of the two
/// pointers is null. What the read kept before the error stays tracked: read
/// the identity's contact requests, not only what this returns.
///
/// A resolver that does not hold the wallet's seed is refused before any
/// bucket is read (`ErrorInvalidParameter`). One read runs at a time per
/// wallet, the key exchange sync included: a second call waits for the first.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`; the caller pins it for the call.
/// - `secret_store` must be a valid, non-destroyed handle from
///   `dash_sdk_key_exchange_secret_store_create`; the caller pins it for the
///   call.
/// - `out_requests` and `out_report` must be valid, writable pointers.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_sync_private_contact_requests_v2(
    wallet_handle: Handle,
    core_signer_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    out_requests: *mut ContactRequestHandleArray,
    out_report: *mut PrivateContactRequestV2SyncReportFFI,
) -> PlatformWalletFFIResult {
    catch_key_exchange_read_panic(
        "platform_wallet_sync_private_contact_requests_v2",
        || unsafe {
            sync_private_contact_requests_v2_inner(
                wallet_handle,
                core_signer_handle,
                secret_store,
                out_requests,
                out_report,
            )
        },
    )
}

/// Body of [`platform_wallet_sync_private_contact_requests_v2`], as an
/// ordinary Rust function so a panic unwinds into its guard.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn sync_private_contact_requests_v2_inner(
    wallet_handle: Handle,
    core_signer_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    out_requests: *mut ContactRequestHandleArray,
    out_report: *mut PrivateContactRequestV2SyncReportFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_requests);
    check_ptr!(out_report);
    unsafe {
        *out_requests = ContactRequestHandleArray::empty();
        *out_report = PrivateContactRequestV2SyncReportFFI::default();
    }
    check_ptr!(core_signer_handle);
    check_ptr!(secret_store);
    if let Err(result) = ensure_not_on_runtime("contact request sync") {
        return result;
    }

    // Look the wallet up under the registry guard, but read outside it: a
    // read takes many pages, and a registry read guard held across that wait
    // would stall `platform_wallet_destroy`.
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        (
            wallet.identity().clone(),
            wallet.wallet_id(),
            wallet.network(),
        )
    });
    let (identity, wallet_id, network) = unwrap_option_or_return!(option);
    // SAFETY: the caller pins the resolver and the store for the duration of
    // this call, and `block_on_worker` blocks this frame until the task
    // completes.
    let crypto = unsafe {
        resolver_key_exchange_crypto_provider(core_signer_handle, wallet_id, network, secret_store)
    };
    let result =
        block_on_worker(async move { identity.sync_private_contact_requests_v2(&crypto).await });
    let report = match result {
        Ok(report) => report,
        Err(error) => return seed_mismatch_result(error).unwrap_or_else(|error| error.into()),
    };
    // Both made before either is written: a panic in one leaves both empty
    let counts = PrivateContactRequestV2SyncReportFFI::from(&report);
    let requests = ContactRequestHandleArray::from_requests(report.contact_requests);
    unsafe {
        *out_report = counts;
        *out_requests = requests;
    }
    PlatformWalletFFIResult::ok()
}

/// How an identity sends a contact request (`ContactRequestRoute`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactRequestRouteFFI {
    /// With DashPay's older request types, `contactRequest` or
    /// `privateContactRequest`: the only ones that give the contact a key Core
    /// can pay.
    Classical = 0,
    /// Through a key exchange, paid from shielded notes:
    /// `platform_wallet_manager_send_private_contact_request_v2`, which refuses
    /// a contact that holds no key exchange key.
    KeyExchange = 1,
    /// Not yet: the request has to go through a key exchange, and the identity
    /// lacks a key for one. Add its key exchange keys first
    /// (`platform_wallet_identity_needs_key_exchange_keys`).
    KeyExchangeKeysMissing = 2,
}

impl From<ContactRequestRoute> for ContactRequestRouteFFI {
    fn from(route: ContactRequestRoute) -> Self {
        match route {
            ContactRequestRoute::Classical => Self::Classical,
            ContactRequestRoute::KeyExchange => Self::KeyExchange,
            ContactRequestRoute::KeyExchangeKeysMissing => Self::KeyExchangeKeysMissing,
        }
    }
}

/// Write to `out_route` how `identity_id`, an identity of the wallet, sends a
/// contact request to `contact_id` now, or accepts one from it
/// (`IdentityWallet::contact_request_route`), one of
/// [`ContactRequestRouteFFI`]'s values. It reads the network's DashPay
/// contract and both identities, proved, on every call.
///
/// `contact_id` is null while the contact is not known: only the identity's
/// own side is judged, so ask again once it is. `qr_uri`, null otherwise, is
/// the text of a scanned auto-accept QR, whose name gives the contact
/// (`IdentityWallet::contact_request_route_from_qr`). At most one of the two
/// may be given (`ErrorInvalidParameter`).
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `contact_id`, when non-null, must point to 32 readable bytes.
/// - `qr_uri`, when non-null, must be a valid NUL-terminated UTF-8 C string.
/// - `out_route` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_get_contact_request_route(
    wallet_handle: Handle,
    identity_id: *const u8,
    contact_id: *const u8,
    qr_uri: *const c_char,
    out_route: *mut u8,
) -> PlatformWalletFFIResult {
    catch_key_exchange_read_panic("platform_wallet_get_contact_request_route", || {
        check_ptr!(out_route);
        let identity_id = unwrap_result_or_return!(unsafe { read_identifier(identity_id) });
        if !contact_id.is_null() && !qr_uri.is_null() {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "give the contact's id or a QR's text, not both",
            );
        }
        let contact_id = if contact_id.is_null() {
            None
        } else {
            Some(unwrap_result_or_return!(unsafe {
                read_identifier(contact_id)
            }))
        };
        let qr_uri = if qr_uri.is_null() {
            None
        } else {
            let uri = unsafe { CStr::from_ptr(qr_uri) };
            Some(unwrap_result_or_return!(uri.to_str()).to_string())
        };
        if let Err(result) = ensure_not_on_runtime("contact request route") {
            return result;
        }
        let option =
            PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
        let identity = unwrap_option_or_return!(option);
        let route = block_on_worker(async move {
            match qr_uri {
                Some(uri) => {
                    identity
                        .contact_request_route_from_qr(&identity_id, &uri)
                        .await
                }
                None => {
                    identity
                        .contact_request_route(&identity_id, contact_id.as_ref())
                        .await
                }
            }
        });
        let route = unwrap_result_or_return!(route);
        unsafe { *out_route = ContactRequestRouteFFI::from(route) as u8 };
        PlatformWalletFFIResult::ok()
    })
}

/// Send a contact request through a key exchange from `sender_identity_id`,
/// one of the wallet's identities, to `recipient_identity_id`, paying for it
/// from `account`'s shielded notes
/// (`PlatformWallet::send_private_contact_request_v2`), so nothing on chain
/// names either identity. One payment writes the request, and the key exchange
/// it is written under when the two have none. A request to an identity that
/// has one already is a rotation and gives it a new shielded address to pay.
///
/// `mnemonic_resolver_handle` supplies the Orchard spend authority and the
/// sender's keys, which stay inside the resolver-backed signer; no identity
/// signer is needed. `secret_store` is the host's secure store, as
/// [`platform_wallet_sync_private_contact_requests_v2`] takes it.
///
/// Writes a handle into `CONTACT_REQUEST_STORAGE` to `out_request_handle`
/// (release with `contact_request_destroy`).
///
/// Refusals before the payment carry the class `NotSent`, with the codes of
/// `platform_wallet_manager_send_key_exchange` for the two identities' keys
/// and the account's funds. `ErrorPrivateContactRequestPending` with
/// `MaybeSent` means the request is paid for and not read back yet: do not
/// send again; the next [`platform_wallet_sync_private_contact_requests_v2`]
/// reads it. `ErrorShieldedSpendUnconfirmed` means the payment may already be
/// on chain; do not send again.
///
/// # Safety
/// - `wallet_id_bytes`, `sender_identity_id` and `recipient_identity_id` must
///   each point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed handle; the
///   caller retains ownership and pins it for the call.
/// - `secret_store` must be a valid, non-destroyed handle from
///   `dash_sdk_key_exchange_secret_store_create`; the caller pins it for the
///   call.
/// - `account_label`, when non-null, must be a valid NUL-terminated UTF-8 C
///   string.
/// - `out_request_handle` must be a valid, writable pointer.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_send_private_contact_request_v2(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    account_label: *const c_char,
    out_request_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    // A panic in the proving task must not reach this `extern "C"` frame; the
    // notes may already be spent when it strikes, so the ambiguous
    // spend-unconfirmed contract applies (see `catch_spend_panic`).
    paying_for("contact request", |asked_to_pay| unsafe {
        check_ptr!(out_request_handle);
        *out_request_handle = NULL_HANDLE;
        let recipient = unwrap_result_or_return!(read_identifier(recipient_identity_id));
        let label = if account_label.is_null() {
            None
        } else {
            Some(unwrap_result_or_return!(CStr::from_ptr(account_label).to_str()).to_string())
        };
        send_contact_request_inner(
            handle,
            wallet_id_bytes,
            mnemonic_resolver_handle,
            secret_store,
            account,
            sender_identity_id,
            ContactRequestTarget::Identity(recipient, label),
            out_request_handle,
            asked_to_pay,
        )
    })
}

/// [`platform_wallet_manager_send_private_contact_request_v2`] to the identity
/// whose auto-accept QR was scanned: `uri` is the QR's text
/// (`dash:?du=<username>&dapk=<key>`), whose name is resolved, and the request
/// carries the proof its key signs.
///
/// # Safety
/// As [`platform_wallet_manager_send_private_contact_request_v2`], with `uri`
/// a valid NUL-terminated UTF-8 C string.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_send_private_contact_request_v2_from_qr(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    sender_identity_id: *const u8,
    uri: *const c_char,
    out_request_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    paying_for("contact request", |asked_to_pay| unsafe {
        check_ptr!(out_request_handle);
        *out_request_handle = NULL_HANDLE;
        check_ptr!(uri);
        let uri = unwrap_result_or_return!(CStr::from_ptr(uri).to_str()).to_string();
        send_contact_request_inner(
            handle,
            wallet_id_bytes,
            mnemonic_resolver_handle,
            secret_store,
            account,
            sender_identity_id,
            ContactRequestTarget::Qr(uri),
            out_request_handle,
            asked_to_pay,
        )
    })
}

/// Runs `call`, the body of an export that pays for `operation`, with a flag it raises when it
/// asks the wallet to pay. A failure before that is reported as not sent. A panic is not, whenever
/// it strikes ([`catch_spend_panic`]).
#[cfg(feature = "shielded")]
fn paying_for(
    operation: &'static str,
    call: impl FnOnce(&Cell<bool>) -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_spend_panic(operation, || {
        let asked_to_pay = Cell::new(false);
        let result = call(&asked_to_pay);
        if asked_to_pay.get() || result.code == PlatformWalletFFIResultCode::Success {
            result
        } else {
            result.not_sent()
        }
    })
}

/// The wallet's seed, with whether asking the resolver again can help.
///
/// # Safety
/// `resolver` is a live handle, as the exports require.
#[cfg(feature = "shielded")]
unsafe fn seed_to_pay_with(
    resolver: *mut MnemonicResolverHandle,
    wallet_id: &[u8; 32],
) -> Result<Zeroizing<[u8; 64]>, PlatformWalletFFIResult> {
    unsafe { resolve_seed_from_resolver_classified(resolver, wallet_id) }.map_err(|failure| {
        let mut result = failure.result;
        result.retryable = failure.kind == ResolveFailureKind::Unavailable;
        result
    })
}

/// Whom a contact request is sent to.
#[cfg(feature = "shielded")]
enum ContactRequestTarget {
    /// An identity, with the sender's account label.
    Identity(dpp::prelude::Identifier, Option<String>),
    /// The owner of a scanned auto-accept QR.
    Qr(String),
}

/// Body of the two sends, as an ordinary Rust function so a panic unwinds into
/// [`catch_spend_panic`].
///
/// # Safety
/// Identical contract to the exports that call it.
#[cfg(feature = "shielded")]
#[allow(clippy::too_many_arguments)]
unsafe fn send_contact_request_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    sender_identity_id: *const u8,
    target: ContactRequestTarget,
    out_request_handle: *mut Handle,
    asked_to_pay: &Cell<bool>,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(secret_store);
    // Before the first blocking call, so a call from a wallet callback is
    // refused as not started rather than panicking into the spend guard.
    if let Err(result) = ensure_not_on_runtime("contact request send") {
        return result;
    }
    let mut wallet_id = [0u8; 32];
    unsafe { std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32) };
    let sender = unwrap_result_or_return!(unsafe { read_identifier(sender_identity_id) });
    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(pair) => pair,
        Err(result) => return result,
    };
    let seed = match unsafe { seed_to_pay_with(mnemonic_resolver_handle, &wallet_id) } {
        Ok(seed) => seed,
        Err(result) => return result,
    };
    // SAFETY: the caller pins the resolver and the store for the duration of
    // this call, and `block_on_worker` blocks this frame until the task
    // completes.
    let crypto = unsafe {
        resolver_key_exchange_crypto_provider(
            mnemonic_resolver_handle,
            wallet_id,
            wallet.network(),
            secret_store,
        )
    };

    // The proof runs on a worker thread: Halo 2 synthesis recurses past the
    // iOS dispatch-thread stack.
    asked_to_pay.set(true);
    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        let result = match target {
            ContactRequestTarget::Identity(recipient, label) => {
                wallet
                    .send_private_contact_request_v2(
                        &coordinator,
                        seed.as_ref(),
                        account,
                        &sender,
                        &recipient,
                        label,
                        AutoAcceptProofSource::None,
                        &crypto,
                        &prover,
                    )
                    .await
            }
            ContactRequestTarget::Qr(uri) => {
                wallet
                    .send_private_contact_request_v2_from_qr(
                        &coordinator,
                        seed.as_ref(),
                        account,
                        &sender,
                        &uri,
                        &crypto,
                        &prover,
                    )
                    .await
            }
        };
        poke_sync_on_unconfirmed(&result, handle);
        result
    });
    match result {
        Ok(request) => {
            unsafe { *out_request_handle = CONTACT_REQUEST_STORAGE.insert(request) };
            PlatformWalletFFIResult::ok()
        }
        Err(error) => seed_mismatch_result(error)
            .unwrap_or_else(|error| map_spend_result(Err(error), "contact request")),
    }
}

/// Accept a contact request of any type with a request through a key exchange
/// to its sender (`PlatformWallet::accept_contact_request_v2`), sent and paid
/// for as [`platform_wallet_manager_send_private_contact_request_v2`], whose
/// errors it returns. A request the wallet sent to that identity already is
/// adopted as the reply, and nothing is paid.
///
/// `request_handle` is a live `CONTACT_REQUEST_STORAGE` handle of the incoming
/// request. Writes a handle into `ESTABLISHED_CONTACT_STORAGE` to
/// `out_established_handle` (release with `established_contact_destroy`).
///
/// # Safety
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` and `secret_store` as for the send.
/// - `out_established_handle` must be a valid, writable pointer.
#[cfg(feature = "shielded")]
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_accept_contact_request_v2(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    request_handle: Handle,
    out_established_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    // Same panic contract as the send: the reply's notes may be spent.
    paying_for("contact request accept", |asked_to_pay| unsafe {
        accept_contact_request_inner(
            handle,
            wallet_id_bytes,
            mnemonic_resolver_handle,
            secret_store,
            account,
            request_handle,
            out_established_handle,
            asked_to_pay,
        )
    })
}

/// Body of [`platform_wallet_manager_accept_contact_request_v2`], as an
/// ordinary Rust function so a panic unwinds into [`catch_spend_panic`].
///
/// # Safety
/// Identical contract to the export that calls it.
#[cfg(feature = "shielded")]
#[allow(clippy::too_many_arguments)]
unsafe fn accept_contact_request_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    request_handle: Handle,
    out_established_handle: *mut Handle,
    asked_to_pay: &Cell<bool>,
) -> PlatformWalletFFIResult {
    check_ptr!(out_established_handle);
    unsafe { *out_established_handle = NULL_HANDLE };
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(secret_store);
    if let Err(result) = ensure_not_on_runtime("contact request accept") {
        return result;
    }
    let mut wallet_id = [0u8; 32];
    unsafe { std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32) };
    let request = CONTACT_REQUEST_STORAGE.with_item(request_handle, |request| request.clone());
    let request = unwrap_option_or_return!(request);
    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(pair) => pair,
        Err(result) => return result,
    };
    let seed = match unsafe { seed_to_pay_with(mnemonic_resolver_handle, &wallet_id) } {
        Ok(seed) => seed,
        Err(result) => return result,
    };
    // SAFETY: as in the send.
    let crypto = unsafe {
        resolver_key_exchange_crypto_provider(
            mnemonic_resolver_handle,
            wallet_id,
            wallet.network(),
            secret_store,
        )
    };
    asked_to_pay.set(true);
    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        let result = wallet
            .accept_contact_request_v2(
                &coordinator,
                seed.as_ref(),
                account,
                &request,
                &crypto,
                &prover,
            )
            .await;
        poke_sync_on_unconfirmed(&result, handle);
        result
    });
    match result {
        Ok(contact) => {
            unsafe { *out_established_handle = ESTABLISHED_CONTACT_STORAGE.insert(contact) };
            PlatformWalletFFIResult::ok()
        }
        Err(error) => seed_mismatch_result(error)
            .unwrap_or_else(|error| map_spend_result(Err(error), "contact request accept")),
    }
}

#[cfg(test)]
#[path = "key_exchange_contact_requests/tests.rs"]
mod tests;
