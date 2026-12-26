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
//! Sending and accepting one are not exported: the wallet has neither yet.

use platform_wallet::{KeyExchangeReadDisposition, PrivateContactRequestV2SyncReport};
use rs_sdk_ffi::MnemonicResolverHandle;

use crate::dashpay::{resolver_key_exchange_crypto_provider, ContactRequestHandleArray};
use crate::error::*;
use crate::handle::*;
use crate::key_exchange_secret_store::KeyExchangeSecretStoreHandle;
use crate::key_exchanges::catch_key_exchange_read_panic;
use crate::private_contact_request::{saturating_count, seed_mismatch_result};
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::{check_ptr, unwrap_option_or_return};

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
            disposition: match report.disposition {
                KeyExchangeReadDisposition::Complete => KEY_EXCHANGE_READ_COMPLETE,
                KeyExchangeReadDisposition::Blocked => KEY_EXCHANGE_READ_BLOCKED,
                KeyExchangeReadDisposition::ReadAgain => KEY_EXCHANGE_READ_AGAIN,
            },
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

#[cfg(test)]
#[path = "key_exchange_contact_requests/tests.rs"]
mod tests;
