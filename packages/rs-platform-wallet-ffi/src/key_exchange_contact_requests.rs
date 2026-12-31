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
//! - [`platform_wallet_get_contact_request_route`]: how an identity sends a
//!   contact request to a contact now, or which keys it adds first, so a host
//!   offers the send that works and holds no protocol version of its own.
//! - [`platform_wallet_manager_send_private_contact_request_v2`]: send a first
//!   request, or a further one, through a key exchange.
//! - [`platform_wallet_manager_send_private_contact_request_v2_from_code`]: send a
//!   first one to the owner of a scanned contact code.
//! - [`platform_wallet_manager_accept_contact_request_v2`]: accept a request of
//!   any type with one.
//! - [`managed_identity_is_key_exchange_request_pending`]: whether a request to
//!   a contact is being paid for, or was and is not read back yet.
//! - [`platform_wallet_manager_get_latest_contact_requests`]: which kind of
//!   request went each way last between an identity and a contact, and whether
//!   another one can follow. [`platform_wallet_manager_get_latest_contact_requests_with`]
//!   answers for many contacts of an identity in one call.
//! - [`managed_identity_get_contact_request_address_roots`]: the 16 Core
//!   addresses a request gives, to look at. No payment may use one yet.
//!
//! The send and the accept pay from shielded notes, in one payment that also
//! writes the key exchange when the two identities have none. They are built
//! with the `shielded` feature only.
//!
//! A host reads the requests first
//! ([`platform_wallet_sync_private_contact_requests_v2`]), then asks for the
//! route, then sends: until that read has run in the process, the route and
//! the older sends may refuse with `ErrorPrivateContactStoreNotRead`.

use dash_sdk::platform::dashpay::{
    PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS, PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN,
};
use dpp::prelude::Identifier;
use platform_wallet::{
    ContactRequestRoute, KeyExchangeReadDisposition, LatestContactRequest, LatestContactRequests,
    PlatformWallet, PrivateContactRequestV2SyncReport, RotationReadiness,
};
use rs_sdk_ffi::MnemonicResolverHandle;
use std::slice;
use std::sync::Arc;

use crate::dashpay::{resolver_key_exchange_crypto_provider, ContactRequestHandleArray};
use crate::error::*;
use crate::handle::*;
use crate::key_exchange_secret_store::KeyExchangeSecretStoreHandle;
use crate::key_exchanges::catch_key_exchange_read_panic;
use crate::private_contact_request::{saturating_count, seed_mismatch_result};
use crate::runtime::{block_on_worker, ensure_not_on_runtime, runtime};
use crate::types::read_identifier;
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};

#[cfg(feature = "shielded")]
use {
    crate::contact_request::CONTACT_REQUEST_STORAGE,
    crate::dashpay::ResolverContactCryptoProvider,
    crate::established_contact::ESTABLISHED_CONTACT_STORAGE,
    crate::identity_keys_from_mnemonic::{
        resolve_seed_from_resolver_classified, ResolveFailureKind,
    },
    crate::shielded_send::{
        map_spend_result, poke_sync_on_unconfirmed, resolve_wallet_and_coordinator, spend_panic,
    },
    crate::wait_result::{guarded_write, keep},
    platform_wallet::wallet::shielded::{CachedOrchardProver, NetworkShieldedCoordinator},
    platform_wallet::{
        KeyExchangeRequestIntent, KeyExchangeRequestOutcome, PlatformWalletError,
        SigningMaterialFailure, Written,
    },
    rs_sdk_ffi::wait_result::WaitEvidence,
    std::cell::Cell,
    std::ffi::CStr,
    std::future::Future,
    std::os::raw::c_char,
    std::ptr,
    zeroize::Zeroizing,
};

/// The read is complete: everything the network held for the wallet's
/// identities when it asked is read and tracked.
pub const KEY_EXCHANGE_READ_COMPLETE: u8 = 1;
/// Something is left that another read right now would stop at again. Something
/// else has to change first: the secure store is unlocked
/// (`wrapping_key_unavailable`), a node that was behind catches up
/// (`entries_not_served`), or an exchange's secret the wallet could not open
/// again can be opened.
pub const KEY_EXCHANGE_READ_BLOCKED: u8 = 2;
/// Something is left that another read may reach. The call read twice by itself
/// where only entries that arrived meanwhile were left, so a host does not loop.
pub const KEY_EXCHANGE_READ_AGAIN: u8 = 3;

/// `disposition` as the reports of the two reads give it: one of the
/// `KEY_EXCHANGE_READ_*` values.
pub(crate) fn disposition_number(disposition: KeyExchangeReadDisposition) -> u8 {
    match disposition {
        KeyExchangeReadDisposition::Complete => KEY_EXCHANGE_READ_COMPLETE,
        KeyExchangeReadDisposition::Blocked => KEY_EXCHANGE_READ_BLOCKED,
        KeyExchangeReadDisposition::ReadAgain => KEY_EXCHANGE_READ_AGAIN,
    }
}

/// What one read of the contact requests through a key exchange found
/// (`PrivateContactRequestV2SyncReport`). The `u32` counts saturate at
/// `u32::MAX`.
///
/// `disposition` is what the wallet says of the read as a whole: a host decides
/// from it whether requests may be missing and whether to read again, never from
/// the counts.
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
    /// Whether the read is complete, and whether reading again can get further:
    /// one of `KEY_EXCHANGE_READ_COMPLETE`, `KEY_EXCHANGE_READ_BLOCKED` and
    /// `KEY_EXCHANGE_READ_AGAIN` (`KeyExchangeReadDisposition`). 0 in the empty
    /// report of a call that failed.
    pub disposition: u8,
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
//   57        disposition                 u8
//   58..=63   (tail padding to 8)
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
const _: () =
    assert!(std::mem::offset_of!(PrivateContactRequestV2SyncReportFFI, disposition) == 57);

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
            disposition: disposition_number(report.disposition),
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

/// [`platform_wallet_get_contact_request_route`]: with DashPay's older request
/// types, a `contactRequest` document or a `privateContactRequest`.
pub const CONTACT_REQUEST_ROUTE_CLASSICAL: u8 = 0;
/// [`platform_wallet_get_contact_request_route`]: through a key exchange, paid
/// from shielded notes
/// (`platform_wallet_manager_send_private_contact_request_v2`).
pub const CONTACT_REQUEST_ROUTE_KEY_EXCHANGE: u8 = 1;
/// [`platform_wallet_get_contact_request_route`]: not yet. The request has to
/// go through a key exchange, and the identity lacks a key for one. Add its key
/// exchange keys first (`platform_wallet_identity_needs_key_exchange_keys`).
pub const CONTACT_REQUEST_ROUTE_KEY_EXCHANGE_KEYS_MISSING: u8 = 2;
/// [`platform_wallet_get_contact_request_route`]: not yet. The contact holds
/// the classical DashPay keys and none a key exchange is written to, and the
/// identity lacks the classical ones. Add those first
/// (`platform_wallet_identity_needs_classical_dashpay_keys`).
pub const CONTACT_REQUEST_ROUTE_CLASSICAL_KEYS_MISSING: u8 = 3;

/// `route` as [`platform_wallet_get_contact_request_route`] gives it.
fn route_number(route: ContactRequestRoute) -> u8 {
    match route {
        ContactRequestRoute::Classical => CONTACT_REQUEST_ROUTE_CLASSICAL,
        ContactRequestRoute::KeyExchange => CONTACT_REQUEST_ROUTE_KEY_EXCHANGE,
        ContactRequestRoute::KeyExchangeKeysMissing => {
            CONTACT_REQUEST_ROUTE_KEY_EXCHANGE_KEYS_MISSING
        }
        ContactRequestRoute::ClassicalKeysMissing => CONTACT_REQUEST_ROUTE_CLASSICAL_KEYS_MISSING,
    }
}

/// Write to `out_route` how `identity_id`, an identity of the wallet, sends a
/// contact request to `contact_id` now, or replies to one from it
/// (`IdentityWallet::contact_request_route`): one of the
/// `CONTACT_REQUEST_ROUTE_*` values. It reads the network's DashPay contract
/// and both identities, proved, on every call.
///
/// `contact_id` is null while the contact is not known: only the identity's
/// own side is judged then, so ask again once it is.
///
/// A contact that holds no key for either kind is left to the send, which
/// refuses it. `ErrorPrivateContactStoreNotRead` means the wallet has not read
/// yet what this identity sent through key exchanges: run
/// [`platform_wallet_sync_private_contact_requests_v2`] and ask again. Every
/// error of the wallet carries the class `NotSent`, and an error leaves
/// `out_route` as the caller set it.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `contact_id`, when non-null, must point to 32 readable bytes.
/// - `out_route` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_get_contact_request_route(
    wallet_handle: Handle,
    identity_id: *const u8,
    contact_id: *const u8,
    out_route: *mut u8,
) -> PlatformWalletFFIResult {
    catch_key_exchange_read_panic("platform_wallet_get_contact_request_route", || {
        check_ptr!(out_route);
        let identity_id = unwrap_result_or_return!(unsafe { read_identifier(identity_id) });
        let contact_id = if contact_id.is_null() {
            None
        } else {
            Some(unwrap_result_or_return!(unsafe {
                read_identifier(contact_id)
            }))
        };
        if let Err(result) = ensure_not_on_runtime("contact request route") {
            return result;
        }
        let option =
            PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
        let identity = unwrap_option_or_return!(option);
        let route = unwrap_result_or_return!(block_on_worker(async move {
            identity
                .contact_request_route(&identity_id, contact_id.as_ref())
                .await
        }));
        unsafe { *out_route = route_number(route) };
        PlatformWalletFFIResult::ok()
    })
}

/// Whether a contact request through a key exchange from this identity to
/// `contact_id` is being paid for, or was paid for and is not read back yet
/// (`DashPayState::key_exchange_request_pending`), into `out_is_pending`. A
/// host shows the contact as pending while it is.
///
/// [`platform_wallet_sync_private_contact_requests_v2`] ends it once it reads
/// the request. A pass that returns without doing so says nothing about the
/// payment, so read this again after each.
///
/// A payment that never executes leaves it true until the next send through a
/// key exchange to the contact (dashpay/platform#7030). The wallet decides
/// about such a send itself: it refuses one while the earlier payment may still
/// land, and a `KEY_EXCHANGE_REQUEST_INTENT_FIRST` finds a request that did.
///
/// After a restart it is true again for a payment that may still land, once the
/// wallet is bound to its shielded store. It reads false for one that was seen
/// to execute and whose request was not read back before the restart.
///
/// `identity_handle` is a snapshot (`platform_wallet_get_managed_identity`):
/// take a new one for each read. `platform_wallet_get_private_pair_held` is
/// true for these requests too, and for a private request of the older type.
///
/// `out_is_pending` is reset to false first.
///
/// # Safety
/// - `contact_id` must point to 32 readable bytes.
/// - `out_is_pending` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn managed_identity_is_key_exchange_request_pending(
    identity_handle: Handle,
    contact_id: *const u8,
    out_is_pending: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_is_pending);
    unsafe { *out_is_pending = false };
    let contact_id = unwrap_result_or_return!(unsafe { read_identifier(contact_id) });
    let option = MANAGED_IDENTITY_STORAGE.with_item(identity_handle, |identity| {
        identity.dashpay().key_exchange_request_pending(&contact_id)
    });
    let pending = unwrap_option_or_return!(option);
    unsafe { *out_is_pending = pending };
    PlatformWalletFFIResult::ok()
}

/// The bytes [`managed_identity_get_contact_request_address_roots`] writes: 16
/// roots of 32 bytes.
const ADDRESS_ROOTS_LEN: usize = 512;
const _: () = assert!(
    PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS * PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN
        == ADDRESS_ROOTS_LEN
);

/// Write to `out_roots` the script tree roots of the 16 Core addresses that a
/// contact request through a key exchange gives its recipient
/// (`ManagedIdentity::contact_request_address_roots`): 512 bytes, 32 for each
/// root, in the request's order and as they were read from the chain. The
/// request is the latest one tracked from `contact_id`, or to it when
/// `outgoing`.
///
/// They are here to be looked at and compared. **Nothing may be paid to one**:
/// Core does not take such an output yet.
///
/// `out_found` is false, and `out_roots` as the caller set it, when the identity
/// tracks no request in that direction, when the request is of an older type,
/// which gives no such address, and when this wallet has not read the request
/// itself yet. A host that stores contacts and not key exchanges is in the last
/// case after each start, until its first
/// [`platform_wallet_sync_private_contact_requests_v2`]. A request made before
/// wallets derived these addresses is found, with 512 zero bytes.
///
/// `identity_handle` is a snapshot (`platform_wallet_get_managed_identity`):
/// take a new one after a sync. `out_found` is reset to false first.
///
/// # Safety
/// - `contact_id` must point to 32 readable bytes.
/// - `out_roots` must point to 512 writable bytes.
/// - `out_found` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn managed_identity_get_contact_request_address_roots(
    identity_handle: Handle,
    contact_id: *const u8,
    outgoing: bool,
    out_roots: *mut u8,
    out_found: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_found);
    unsafe { *out_found = false };
    check_ptr!(out_roots);
    let contact_id = unwrap_result_or_return!(unsafe { read_identifier(contact_id) });
    let option = MANAGED_IDENTITY_STORAGE.with_item(identity_handle, |identity| {
        let dashpay = identity.dashpay();
        let request = if outgoing {
            dashpay.outgoing_request(&contact_id)
        } else {
            dashpay.incoming_request(&contact_id)
        };
        request.and_then(|request| identity.contact_request_address_roots(request))
    });
    if let Some(roots) = unwrap_option_or_return!(option) {
        // SAFETY: the caller gives 512 writable bytes, which is what the roots are (checked above)
        unsafe {
            std::ptr::copy_nonoverlapping(
                roots.as_flattened().as_ptr(),
                out_roots,
                ADDRESS_ROOTS_LEN,
            );
            *out_found = true;
        }
    }
    PlatformWalletFFIResult::ok()
}

/// [`LatestContactRequestsFFI`]: the wallet tracks no request in this direction.
pub const LATEST_CONTACT_REQUEST_NONE: u8 = 1;
/// [`LatestContactRequestsFFI`]: it is one of DashPay's older types, a
/// `contactRequest` document or a `privateContactRequest`.
pub const LATEST_CONTACT_REQUEST_OLDER_TYPE: u8 = 2;
/// [`LatestContactRequestsFFI`]: it is one through a key exchange.
pub const LATEST_CONTACT_REQUEST_KEY_EXCHANGE: u8 = 3;

/// `rotation` of [`LatestContactRequestsFFI`]: another request can follow the
/// latest one (`KEY_EXCHANGE_REQUEST_INTENT_ROTATION`).
pub const KEY_EXCHANGE_ROTATION_POSSIBLE: u8 = 1;
/// `rotation` of [`LatestContactRequestsFFI`]: the identity sent the contact no
/// request through a key exchange that one could follow.
pub const KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW: u8 = 2;
/// `rotation` of [`LatestContactRequestsFFI`]: a request to the contact, of any
/// type, is being sent or may still land.
pub const KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED: u8 = 3;
/// `rotation` of [`LatestContactRequestsFFI`]: every account reference to the
/// contact is used, and no further request can be sent
/// (`ErrorKeyExchangeRequestsUsedUp`).
pub const KEY_EXCHANGE_ROTATION_REFERENCES_USED_UP: u8 = 4;
/// `rotation` of [`LatestContactRequestsFFI`]: the wallet has not read every
/// request between the two, as after each start before the first
/// [`platform_wallet_sync_private_contact_requests_v2`], and later while one left
/// something. Read them and ask again; whether another read helps is for the
/// read's `disposition` to say. It does not mean that an earlier request is
/// unsettled: that is `KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED`, read or not. An
/// identity without a key for key exchanges that is in none has nothing to read,
/// and never gets this.
pub const KEY_EXCHANGE_ROTATION_NOT_READ_YET: u8 = 5;

/// How the latest contact requests between an identity of the wallet and a
/// contact went (`LatestContactRequests`). Every field is 0 when the call
/// failed, which is none of their values.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LatestContactRequestsFFI {
    /// The identity's to the contact: one of the `LATEST_CONTACT_REQUEST_*`
    /// values.
    pub sent: u8,
    /// The contact's to the identity: one of the `LATEST_CONTACT_REQUEST_*`
    /// values.
    pub received: u8,
    /// Whether the identity can send the contact another request through a key
    /// exchange: one of the `KEY_EXCHANGE_ROTATION_*` values. Only
    /// `KEY_EXCHANGE_ROTATION_POSSIBLE` says that it can: a host that meets a
    /// value it does not know offers none.
    pub rotation: u8,
}

impl From<LatestContactRequests> for LatestContactRequestsFFI {
    fn from(latest: LatestContactRequests) -> Self {
        let kind = |request| match request {
            LatestContactRequest::None => LATEST_CONTACT_REQUEST_NONE,
            LatestContactRequest::OlderType => LATEST_CONTACT_REQUEST_OLDER_TYPE,
            LatestContactRequest::ThroughKeyExchange => LATEST_CONTACT_REQUEST_KEY_EXCHANGE,
        };
        Self {
            sent: kind(latest.sent),
            received: kind(latest.received),
            rotation: match latest.rotation {
                RotationReadiness::Possible => KEY_EXCHANGE_ROTATION_POSSIBLE,
                RotationReadiness::NothingToFollow => KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW,
                RotationReadiness::EarlierUnsettled => KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED,
                RotationReadiness::ReferencesUsedUp => KEY_EXCHANGE_ROTATION_REFERENCES_USED_UP,
                RotationReadiness::NotReadYet => KEY_EXCHANGE_ROTATION_NOT_READ_YET,
            },
        }
    }
}

/// Write to `out_latest` which kind of contact request went each way last
/// between `identity_id`, an identity of the wallet, and `contact_id`, and
/// whether the identity can send another one through a key exchange
/// (`PlatformWallet::latest_contact_requests`).
///
/// It asks neither the network nor the signer. It is what the wallet tracks, as
/// far as it has read: run [`platform_wallet_sync_private_contact_requests_v2`]
/// first. Before that `rotation` is `KEY_EXCHANGE_ROTATION_NOT_READ_YET`, or
/// `KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED`, which comes before every other
/// answer. A host decides from `rotation` whether to offer one; the send reads on
/// before it decides, and may still refuse. Whether the keys of the two
/// identities and the funds are enough for one is not looked at.
///
/// The answer comes from the rules the wallet judges its sends by, in every
/// build. Without the `shielded` feature it is by the older types of request.
/// With it, a wallet whose manager has no shielded store configured yet may
/// refuse every contact request, and then says so with
/// `KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED`.
///
/// `handle` is the manager's. The call waits while the shielded store is
/// written, so do not make it on a main thread.
///
/// `ErrorIdentityNotFound` when the wallet does not manage the identity.
/// `out_latest` is reset to zeros first.
///
/// # Safety
/// - `wallet_id_bytes`, `identity_id` and `contact_id` must each point to 32
///   readable bytes.
/// - `out_latest` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_get_latest_contact_requests(
    handle: Handle,
    wallet_id_bytes: *const u8,
    identity_id: *const u8,
    contact_id: *const u8,
    out_latest: *mut LatestContactRequestsFFI,
) -> PlatformWalletFFIResult {
    unsafe {
        platform_wallet_manager_get_latest_contact_requests_with(
            handle,
            wallet_id_bytes,
            identity_id,
            contact_id.cast(),
            1,
            out_latest,
        )
    }
}

/// [`platform_wallet_manager_get_latest_contact_requests`] for each of the
/// `contact_ids_count` contacts of `contact_ids`, 32 bytes each, in their order:
/// what a list of contacts asks once (`PlatformWallet::latest_contact_requests_with`).
/// `out_latest` has room for as many answers. All of them are reset to zeros
/// first, and stay so when the call fails.
///
/// # Safety
/// - `wallet_id_bytes` and `identity_id` must each point to 32 readable bytes.
/// - `contact_ids` must point to `contact_ids_count` readable ids of 32 bytes,
///   and `out_latest` to as many writable [`LatestContactRequestsFFI`]. Either
///   may be null when the count is 0.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_get_latest_contact_requests_with(
    handle: Handle,
    wallet_id_bytes: *const u8,
    identity_id: *const u8,
    contact_ids: *const [u8; 32],
    contact_ids_count: usize,
    out_latest: *mut LatestContactRequestsFFI,
) -> PlatformWalletFFIResult {
    let (contact_ids, out_latest) = if contact_ids_count == 0 {
        (Vec::new(), &mut [][..])
    } else {
        check_ptr!(out_latest);
        let out_latest = unsafe { slice::from_raw_parts_mut(out_latest, contact_ids_count) };
        out_latest.fill(LatestContactRequestsFFI::default());
        check_ptr!(contact_ids);
        let contact_ids = unsafe { slice::from_raw_parts(contact_ids, contact_ids_count) };
        let contact_ids = contact_ids.iter().copied().map(Identifier::from).collect();
        (contact_ids, out_latest)
    };
    let wallet_id = unwrap_result_or_return!(unsafe { read_identifier(wallet_id_bytes) });
    let identity_id = unwrap_result_or_return!(unsafe { read_identifier(identity_id) });
    if let Err(result) = ensure_not_on_runtime("latest contact requests") {
        return result;
    }
    let wallet = unwrap_result_or_return!(resolve_wallet(handle, wallet_id.as_bytes()));
    let latest = unwrap_result_or_return!(block_on_worker(async move {
        wallet
            .latest_contact_requests_with(&identity_id, &contact_ids)
            .await
    }));
    for (out, latest) in out_latest.iter_mut().zip(latest) {
        *out = latest.into();
    }
    PlatformWalletFFIResult::ok()
}

/// The wallet of `wallet_id` in the manager behind `handle`.
fn resolve_wallet(
    handle: Handle,
    wallet_id: &[u8; 32],
) -> Result<Arc<PlatformWallet>, PlatformWalletFFIResult> {
    PLATFORM_WALLET_MANAGER_STORAGE
        .with_item(handle, |manager| {
            runtime().block_on(manager.get_wallet(wallet_id))
        })
        .ok_or_else(|| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
                format!("invalid manager handle: {handle}"),
            )
        })?
        .ok_or_else(|| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                format!("wallet not found: {}", hex::encode(wallet_id)),
            )
        })
}

/// `intent` of [`platform_wallet_manager_send_private_contact_request_v2`]: the
/// first request to the contact. One already sent is the answer, and nothing is
/// paid.
pub const KEY_EXCHANGE_REQUEST_INTENT_FIRST: u8 = 0;
/// `intent` of [`platform_wallet_manager_send_private_contact_request_v2`]:
/// another request, after the latest one the user was told of, which gives the
/// contact new addresses. One that was sent and that no call has returned yet
/// (the app was ended, no node answered, another device sent it) is the answer,
/// once, and nothing is paid ([`KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT`]).
/// The call after that pays, so never repeat one without asking the user.
pub const KEY_EXCHANGE_REQUEST_INTENT_ROTATION: u8 = 1;

/// `out_outcome` of [`platform_wallet_manager_send_private_contact_request_v2`]:
/// the request was paid for by this call and read back.
pub const KEY_EXCHANGE_REQUEST_OUTCOME_SENT: u8 = 0;
/// `out_outcome` of [`platform_wallet_manager_send_private_contact_request_v2`]:
/// this request was sent before, by this wallet or another device with its
/// phrase. Nothing was paid. Either intent can end so, and the request can be
/// of an older type.
pub const KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT: u8 = 1;

/// The intent a host gave as `intent`, or `ErrorInvalidParameter` for a number
/// that is none.
#[cfg(feature = "shielded")]
fn read_intent(intent: u8) -> Result<KeyExchangeRequestIntent, PlatformWalletFFIResult> {
    match intent {
        KEY_EXCHANGE_REQUEST_INTENT_FIRST => Ok(KeyExchangeRequestIntent::First),
        KEY_EXCHANGE_REQUEST_INTENT_ROTATION => Ok(KeyExchangeRequestIntent::Rotation),
        unknown => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("unknown contact request intent {unknown}"),
        )),
    }
}

/// `outcome` as [`platform_wallet_manager_send_private_contact_request_v2`]
/// gives it.
#[cfg(feature = "shielded")]
fn outcome_number(outcome: &KeyExchangeRequestOutcome) -> u8 {
    match outcome {
        KeyExchangeRequestOutcome::Sent(_) => KEY_EXCHANGE_REQUEST_OUTCOME_SENT,
        KeyExchangeRequestOutcome::AlreadySent(_) => KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT,
    }
}

/// Send a contact request through a key exchange from `sender_identity_id`,
/// one of the wallet's identities, to `recipient_identity_id`, paying for it
/// from `account`'s shielded notes
/// (`PlatformWallet::send_private_contact_request_v2`), so nothing on chain
/// names either identity. One payment writes the request, and the key exchange
/// it is written under when the two have none that still takes documents.
///
/// `intent` is one of the `KEY_EXCHANGE_REQUEST_INTENT_*` values, and the
/// user's to say: `FIRST` adds a contact and finds a request already sent,
/// `ROTATION` pays for another one, unless one was sent that no call has
/// returned yet. Only `out_outcome` says whether this call paid.
///
/// `mnemonic_resolver_handle` supplies the Orchard spend authority and the
/// sender's keys, which stay inside the resolver-backed signer; no identity
/// signer is needed. `secret_store` is the host's secure store, as
/// [`platform_wallet_sync_private_contact_requests_v2`] takes it.
/// `account_label` is the sender's name for the account, or null.
///
/// Writes the request the contact has to `out_request_handle`, a handle into
/// `CONTACT_REQUEST_STORAGE` (release with `contact_request_destroy`), and one
/// of the `KEY_EXCHANGE_REQUEST_OUTCOME_*` values to `out_outcome`. On an error
/// the handle is null and `out_outcome` is as the caller set it.
///
/// Everything refused before the payment carries the class `NotSent`, with the
/// codes of `platform_wallet_manager_send_key_exchange` for the two identities'
/// keys and the account's funds, and `retryable` says whether the same call may
/// be run again. `ErrorKeyExchangeRequestsUsedUp` means no further request to
/// this contact can be sent. `ErrorPrivateContactRequestPending` as `NotSent`
/// means an earlier request to the contact is unconfirmed, or, for `ROTATION`,
/// that another send or accept for the contact runs right now. As `MaybeSent`
/// it means this one is paid for and not read back yet: do not send again, the
/// next [`platform_wallet_sync_private_contact_requests_v2`] reads it.
/// `ErrorShieldedSpendUnconfirmed` means the payment may already be on chain;
/// do not send again.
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
/// - `out_request_handle` and `out_outcome` must be valid, writable pointers.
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
    intent: u8,
    account_label: *const c_char,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            paying_for(|asked_to_pay| {
                send_contact_request_inner(
                    handle,
                    wallet_id_bytes,
                    mnemonic_resolver_handle,
                    secret_store,
                    account,
                    sender_identity_id,
                    recipient_identity_id,
                    intent,
                    account_label,
                    out_request_handle,
                    out_outcome,
                    asked_to_pay,
                    evidence,
                )
            })
        },
    )
}

/// [`platform_wallet_manager_send_private_contact_request_v2`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The request is one state transition, a private document create paid from the shielded pool
/// that appends the request and, where the request starts one, its key exchange,
/// `dashpay_key_exchange_contact_request`. With `KEY_EXCHANGE_REQUEST_OUTCOME_SENT` the
/// evidence is what the wait for that payment established. Where the wallet had sent the
/// request and nothing was paid, the evidence is `{"steps": []}`, which says that this call
/// holds no result of a wait, never that nothing was sent.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_send_private_contact_request_v2_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    intent: u8,
    account_label: *const c_char,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            paying_for(|asked_to_pay| {
                send_contact_request_inner(
                    handle,
                    wallet_id_bytes,
                    mnemonic_resolver_handle,
                    secret_store,
                    account,
                    sender_identity_id,
                    recipient_identity_id,
                    intent,
                    account_label,
                    out_request_handle,
                    out_outcome,
                    asked_to_pay,
                    evidence,
                )
            })
        },
    )
}

/// Runs `call`, the body of an export that pays, with a flag it
/// raises right before it asks the wallet to pay. A failure before that carries
/// the wallet's class for it: the one it came with, where the wallet gave it one
/// already, and otherwise that of a refusal before submission.
///
/// A panic in the proving task must not reach the `extern "C"` frame, and the
/// notes may already be spent when it strikes: whenever it does, the ambiguous
/// spend-unconfirmed contract applies. The guard both forms of the export share
/// catches it ([`guarded_write`] with [`spend_panic`]).
#[cfg(feature = "shielded")]
fn paying_for(
    call: impl FnOnce(&Cell<bool>) -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    let asked_to_pay = Cell::new(false);
    let result = call(&asked_to_pay);
    let has_class = result.payment_delivery != PlatformWalletFFIPaymentDelivery::Unknown;
    if asked_to_pay.get() || has_class {
        result
    } else {
        result.refused_before_submission()
    }
}

/// What a panic in a send of a contact request through a key exchange, in any of its forms, and
/// a refusal of its spend are reported under: the name the exports had before their forms shared
/// one guard.
#[cfg(feature = "shielded")]
pub(crate) const SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION: &str = "contact request";
/// The same for [`platform_wallet_manager_accept_contact_request_v2`].
#[cfg(feature = "shielded")]
pub(crate) const ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION: &str = "contact request accept";

/// The success exit every form of a send of a contact request through a key exchange shares:
/// the evidence of the payment's wait is kept first, where it is wanted, and then the request
/// and whether this call paid for it are handed out ([`give_request`]).
///
/// # Safety
/// Both pointers are valid and writable.
#[cfg(feature = "shielded")]
pub(crate) unsafe fn kept_key_exchange_request(
    evidence: &mut WaitEvidence,
    sent: Written<KeyExchangeRequestOutcome>,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
) -> PlatformWalletFFIResult {
    let outcome = keep(evidence, sent);
    unsafe { give_request(&outcome, out_request_handle, out_outcome) };
    PlatformWalletFFIResult::ok()
}

/// The success exit both forms of an accept with a request through a key exchange share: the
/// evidence of the reply's wait is kept first, where it is wanted, and then the contact is
/// handed out.
///
/// # Safety
/// `out_established_handle` is valid and writable.
#[cfg(feature = "shielded")]
pub(crate) unsafe fn kept_key_exchange_contact(
    evidence: &mut WaitEvidence,
    accepted: Written<platform_wallet::EstablishedContact>,
    out_established_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    let contact = keep(evidence, accepted);
    unsafe { *out_established_handle = ESTABLISHED_CONTACT_STORAGE.insert(contact) };
    PlatformWalletFFIResult::ok()
}

/// What a contact request through a key exchange is paid for and signed with.
#[cfg(feature = "shielded")]
struct ContactRequestPayer {
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
    seed: Zeroizing<[u8; 64]>,
    crypto: ResolverContactCryptoProvider,
}

#[cfg(feature = "shielded")]
impl ContactRequestPayer {
    /// The payer of the wallet `wallet_id_bytes` names under the manager
    /// `handle`. A mnemonic that could not be had is refused with the wallet's
    /// class for that failure.
    ///
    /// # Safety
    /// The pointers are not null and as the exports require. The caller pins
    /// the resolver and the store for as long as the payer is used.
    unsafe fn resolve(
        handle: Handle,
        wallet_id_bytes: *const u8,
        mnemonic_resolver_handle: *mut MnemonicResolverHandle,
        secret_store: *const KeyExchangeSecretStoreHandle,
    ) -> Result<Self, PlatformWalletFFIResult> {
        let mut wallet_id = [0u8; 32];
        unsafe { std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32) };
        let (wallet, coordinator) = resolve_wallet_and_coordinator(handle, &wallet_id)?;
        let seed =
            unsafe { resolve_seed_from_resolver_classified(mnemonic_resolver_handle, &wallet_id) }
                .map_err(|failure| {
                    failure.result.without_signing_material(match failure.kind {
                        ResolveFailureKind::Unavailable => SigningMaterialFailure::UnavailableNow,
                        ResolveFailureKind::Permanent => SigningMaterialFailure::PermanentlyInvalid,
                    })
                })?;
        let crypto = unsafe {
            resolver_key_exchange_crypto_provider(
                mnemonic_resolver_handle,
                wallet_id,
                wallet.network(),
                secret_store,
            )
        };
        Ok(Self {
            wallet,
            coordinator,
            seed,
            crypto,
        })
    }

    /// Asks the wallet to pay for `operation`: runs `payment`, the wallet's call, to its end on a
    /// worker thread, since the proof recurses past the stack of an iOS dispatch thread. From here
    /// on the wallet says whether anything was sent, so `asked_to_pay` is raised first.
    ///
    /// What each of these payments needs after it is here, for all of them: a payment with an
    /// unknown outcome wakes the sync that settles it, and an error becomes the result that carries
    /// the wallet's class.
    fn pay<T, Paying>(
        self,
        manager: Handle,
        operation: &str,
        asked_to_pay: &Cell<bool>,
        payment: impl FnOnce(Self, CachedOrchardProver) -> Paying,
    ) -> Result<T, PlatformWalletFFIResult>
    where
        T: Send + 'static,
        Paying: Future<Output = Result<T, PlatformWalletError>> + Send + 'static,
    {
        asked_to_pay.set(true);
        let payment = payment(self, CachedOrchardProver::new());
        let result = block_on_worker(async move {
            let result = payment.await;
            poke_sync_on_unconfirmed(&result, manager);
            result
        });
        result.map_err(|error| {
            seed_mismatch_result(error)
                .unwrap_or_else(|error| map_spend_result(Err(error), operation))
        })
    }
}

/// Body of [`platform_wallet_manager_send_private_contact_request_v2`], as an
/// ordinary Rust function so a panic unwinds into the guard both forms share ([`guarded_write`]).
///
/// # Safety
/// Identical contract to the export that calls it.
#[cfg(feature = "shielded")]
#[allow(clippy::too_many_arguments)]
unsafe fn send_contact_request_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    intent: u8,
    account_label: *const c_char,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    asked_to_pay: &Cell<bool>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_request_handle);
    unsafe { *out_request_handle = NULL_HANDLE };
    check_ptr!(out_outcome);
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(secret_store);
    let sender = unwrap_result_or_return!(unsafe { read_identifier(sender_identity_id) });
    let recipient = unwrap_result_or_return!(unsafe { read_identifier(recipient_identity_id) });
    let intent = unwrap_result_or_return!(read_intent(intent));
    let label = if account_label.is_null() {
        None
    } else {
        let label = unsafe { CStr::from_ptr(account_label) };
        Some(unwrap_result_or_return!(label.to_str()).to_string())
    };
    // Before the first blocking call, so a call from a wallet callback is
    // refused as not started rather than panicking into the spend guard.
    if let Err(result) = ensure_not_on_runtime("contact request send") {
        return result;
    }
    // SAFETY: the caller pins the resolver and the store for the duration of
    // this call, and `block_on_worker` blocks this frame until the task
    // completes.
    let payer = unsafe {
        ContactRequestPayer::resolve(
            handle,
            wallet_id_bytes,
            mnemonic_resolver_handle,
            secret_store,
        )
    };
    let payer = unwrap_result_or_return!(payer);

    let paid = payer.pay(
        handle,
        SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        asked_to_pay,
        |payer, prover| async move {
            payer
                .wallet
                .send_private_contact_request_v2(
                    &payer.coordinator,
                    payer.seed.as_ref(),
                    account,
                    &sender,
                    &recipient,
                    intent,
                    label,
                    &payer.crypto,
                    &prover,
                )
                .await
        },
    );
    let sent = unwrap_result_or_return!(paid);
    unsafe { kept_key_exchange_request(evidence, sent, out_request_handle, out_outcome) }
}

/// Send a first contact request through a key exchange from `sender_identity_id`
/// to `recipient_identity_id`, the owner of a scanned contact code, where the
/// route says so
/// (`CONTACT_REQUEST_ROUTE_KEY_EXCHANGE`;
/// `PlatformWallet::send_private_contact_request_v2_from_code`). It is paid for,
/// answered and refused as
/// [`platform_wallet_manager_send_private_contact_request_v2`] with
/// `KEY_EXCHANGE_REQUEST_INTENT_FIRST`, whose parameters and outputs it shares.
///
/// `recipient_identity_id` is required: the identity the user was asked about,
/// which is the one the code's username resolved to then. The username is looked
/// up again here. Where it belongs to another identity by now, the call is refused
/// with `ErrorShieldedTipRecipientMismatch` (86), `NotSent`, before anything is
/// paid or recorded. This call has no other reason for that code. It says nothing
/// of an earlier send to `recipient_identity_id`.
///
/// `code` is the scanned text. One that cannot be read, or whose username
/// resolves to no identity, is refused as `NotSent`. So is a request that has to
/// go with one of DashPay's older types (`ErrorWalletOperation`, whose message
/// says so), which `platform_wallet_send_contact_request_from_qr` sends.
///
/// From a code that holds a key for requests through a key exchange the request
/// carries a proof that it came from the code. From one that holds a key for the
/// older types it is sent without: `contact_request_has_contact_code_proof` tells
/// which it was.
///
/// # Safety
/// As [`platform_wallet_manager_send_private_contact_request_v2`]. `code` must be
/// a valid NUL-terminated UTF-8 C string.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_send_private_contact_request_v2_from_code(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    code: *const c_char,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            paying_for(|asked_to_pay| {
                send_contact_request_from_code_inner(
                    handle,
                    wallet_id_bytes,
                    mnemonic_resolver_handle,
                    secret_store,
                    account,
                    sender_identity_id,
                    recipient_identity_id,
                    code,
                    out_request_handle,
                    out_outcome,
                    asked_to_pay,
                    evidence,
                )
            })
        },
    )
}

/// [`platform_wallet_manager_send_private_contact_request_v2_from_code`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The evidence is as for
/// [`platform_wallet_manager_send_private_contact_request_v2_with_wait_result`].
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    code: *const c_char,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            paying_for(|asked_to_pay| {
                send_contact_request_from_code_inner(
                    handle,
                    wallet_id_bytes,
                    mnemonic_resolver_handle,
                    secret_store,
                    account,
                    sender_identity_id,
                    recipient_identity_id,
                    code,
                    out_request_handle,
                    out_outcome,
                    asked_to_pay,
                    evidence,
                )
            })
        },
    )
}

/// Body of [`platform_wallet_manager_send_private_contact_request_v2_from_code`],
/// as an ordinary Rust function so a panic unwinds into the guard both forms share ([`guarded_write`]).
///
/// # Safety
/// Identical contract to the export that calls it.
#[cfg(feature = "shielded")]
#[allow(clippy::too_many_arguments)]
unsafe fn send_contact_request_from_code_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    code: *const c_char,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    asked_to_pay: &Cell<bool>,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_request_handle);
    unsafe { *out_request_handle = NULL_HANDLE };
    check_ptr!(out_outcome);
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(secret_store);
    check_ptr!(code);
    let sender = unwrap_result_or_return!(unsafe { read_identifier(sender_identity_id) });
    let recipient = unwrap_result_or_return!(unsafe { read_identifier(recipient_identity_id) });
    let code = unwrap_result_or_return!(unsafe { CStr::from_ptr(code) }.to_str()).to_string();
    if let Err(result) = ensure_not_on_runtime("contact request send") {
        return result;
    }
    // SAFETY: as in the send.
    let payer = unsafe {
        ContactRequestPayer::resolve(
            handle,
            wallet_id_bytes,
            mnemonic_resolver_handle,
            secret_store,
        )
    };
    let payer = unwrap_result_or_return!(payer);

    let paid = payer.pay(
        handle,
        SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        asked_to_pay,
        |payer, prover| async move {
            payer
                .wallet
                .send_private_contact_request_v2_from_code(
                    &payer.coordinator,
                    payer.seed.as_ref(),
                    account,
                    &sender,
                    &recipient,
                    &code,
                    &payer.crypto,
                    &prover,
                )
                .await
        },
    );
    let sent = unwrap_result_or_return!(paid);
    unsafe { kept_key_exchange_request(evidence, sent, out_request_handle, out_outcome) }
}

/// Gives the caller of a send what it asked for: a handle to the request the contact has, and
/// whether this call paid for it.
///
/// # Safety
/// Both pointers are valid and writable.
#[cfg(feature = "shielded")]
unsafe fn give_request(
    outcome: &KeyExchangeRequestOutcome,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
) {
    let request = CONTACT_REQUEST_STORAGE.insert(outcome.request().clone());
    unsafe {
        *out_outcome = outcome_number(outcome);
        *out_request_handle = request;
    }
}

/// Accept a contact request of any type with a request through a key exchange
/// to its sender (`PlatformWallet::accept_contact_request_v2`), sent and paid
/// for as [`platform_wallet_manager_send_private_contact_request_v2`] sends a
/// first one, whose errors it returns. A request of any type the wallet sent to
/// that identity already is adopted as the reply, and nothing is paid. The
/// wallet does not say which of the two it was.
///
/// `request_handle` is a live `CONTACT_REQUEST_STORAGE` handle of the incoming
/// request. Writes a handle into `ESTABLISHED_CONTACT_STORAGE` to
/// `out_established_handle` (release with `established_contact_destroy`), null
/// on an error.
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
    guarded_write(
        ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            paying_for(|asked_to_pay| {
                accept_contact_request_inner(
                    handle,
                    wallet_id_bytes,
                    mnemonic_resolver_handle,
                    secret_store,
                    account,
                    request_handle,
                    out_established_handle,
                    asked_to_pay,
                    evidence,
                )
            })
        },
    )
}

/// [`platform_wallet_manager_accept_contact_request_v2`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// An accept sends one state transition at most, its reply,
/// `dashpay_key_exchange_contact_request`: the evidence is what the wait for its payment
/// established. Where a request sent before was adopted as the reply and nothing was paid, it
/// is `dashpay_contact_request` with `earlier_result_adopted` for a public request that a proved
/// read of this call returned, and `{"steps": []}` for one the wallet only tracked.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_accept_contact_request_v2_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    request_handle: Handle,
    out_established_handle: *mut Handle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            paying_for(|asked_to_pay| {
                accept_contact_request_inner(
                    handle,
                    wallet_id_bytes,
                    mnemonic_resolver_handle,
                    secret_store,
                    account,
                    request_handle,
                    out_established_handle,
                    asked_to_pay,
                    evidence,
                )
            })
        },
    )
}

/// Body of [`platform_wallet_manager_accept_contact_request_v2`], as an
/// ordinary Rust function so a panic unwinds into the guard both forms share ([`guarded_write`]).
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
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_established_handle);
    unsafe { *out_established_handle = NULL_HANDLE };
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(secret_store);
    if let Err(result) = ensure_not_on_runtime(ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION) {
        return result;
    }
    let request = CONTACT_REQUEST_STORAGE.with_item(request_handle, |request| request.clone());
    let request = unwrap_option_or_return!(request);
    // SAFETY: as in the send.
    let payer = unsafe {
        ContactRequestPayer::resolve(
            handle,
            wallet_id_bytes,
            mnemonic_resolver_handle,
            secret_store,
        )
    };
    let payer = unwrap_result_or_return!(payer);

    let paid = payer.pay(
        handle,
        ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        asked_to_pay,
        |payer, prover| async move {
            payer
                .wallet
                .accept_contact_request_v2(
                    &payer.coordinator,
                    payer.seed.as_ref(),
                    account,
                    &request,
                    &payer.crypto,
                    &prover,
                )
                .await
        },
    );
    let accepted = unwrap_result_or_return!(paid);
    unsafe { kept_key_exchange_contact(evidence, accepted, out_established_handle) }
}

#[cfg(test)]
#[path = "key_exchange_contact_requests/tests.rs"]
mod tests;
