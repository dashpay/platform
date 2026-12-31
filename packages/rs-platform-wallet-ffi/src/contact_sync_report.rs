//! FFI binding for the read of DashPay's public contact requests with what it
//! reached.
//!
//! The read goes through the wallet's identities one by one, and one that
//! could not be read does not stop it.
//! [`platform_wallet_sync_contact_requests`](crate::dashpay::platform_wallet_sync_contact_requests)
//! succeeds then without a word about it.
//! [`platform_wallet_sync_contact_requests_reporting`] does the same read and
//! names the identities it did not cover, so that a host says "nothing new"
//! only of those that were read.

use platform_wallet::wallet::identity::network::ContactSyncReport;

use crate::dashpay::ContactRequestHandleArray;
use crate::error::*;
use crate::handle::*;
use crate::private_contact_request::saturating_count;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::types::{platform_wallet_identifier_array_free, IdentifierArray};
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};

/// What one read of the public contact requests reached
/// (`ContactSyncReport`). Release with
/// [`platform_wallet_contact_sync_report_free`].
///
/// An identity the read tried and that is in none of the three lists was read
/// in both directions, and everything found is stored. An identity can be in
/// more than one list.
#[repr(C)]
pub struct ContactSyncReportFFI {
    /// Identities whose received requests could not be read from Platform.
    /// Nothing is known of their requests, sent or received.
    pub failed_identities: IdentifierArray,
    /// Identities whose received requests were read and whose sent ones could
    /// not be.
    pub degraded_identities: IdentifierArray,
    /// Identities whose requests were read and did not all reach local state:
    /// the store refused one, or the wallet or the identity was removed
    /// meanwhile. Reading again reads them again.
    pub unpersisted_identities: IdentifierArray,
    /// How many identities the read tried, those in the lists included.
    /// Saturates at `u32::MAX`.
    pub identities_attempted: u32,
    /// Whether every identity was read and everything found is stored
    /// (`ContactSyncReport::is_complete`): the three lists are empty.
    pub is_complete: bool,
    /// Whether there were identities to read and not one could be read from
    /// Platform (`ContactSyncReport::is_fully_degraded`). A store that refused
    /// everything is not that: Platform answered.
    pub reached_none: bool,
}

// Expected `ContactSyncReportFFI` layout on 64-bit targets:
//
//   0..=15    failed_identities        IdentifierArray
//   16..=31   degraded_identities      IdentifierArray
//   32..=47   unpersisted_identities   IdentifierArray
//   48..=51   identities_attempted     u32
//   52        is_complete              bool
//   53        reached_none             bool
//   54..=55   (tail padding to 8)
//
// Total size = 56, alignment = 8 (from the pointers).
#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<ContactSyncReportFFI>() == 56);
    assert!(align_of::<ContactSyncReportFFI>() == 8);
    assert!(offset_of!(ContactSyncReportFFI, degraded_identities) == 16);
    assert!(offset_of!(ContactSyncReportFFI, unpersisted_identities) == 32);
    assert!(offset_of!(ContactSyncReportFFI, identities_attempted) == 48);
    assert!(offset_of!(ContactSyncReportFFI, is_complete) == 52);
    assert!(offset_of!(ContactSyncReportFFI, reached_none) == 53);
};

impl ContactSyncReportFFI {
    /// No read ran: no lists, nothing tried, and not complete.
    pub fn empty() -> Self {
        Self {
            failed_identities: IdentifierArray::empty(),
            degraded_identities: IdentifierArray::empty(),
            unpersisted_identities: IdentifierArray::empty(),
            identities_attempted: 0,
            is_complete: false,
            reached_none: false,
        }
    }

    fn new(report: &ContactSyncReport) -> Self {
        Self {
            failed_identities: IdentifierArray::new(report.failed_identities.clone()),
            degraded_identities: IdentifierArray::new(report.degraded_identities.clone()),
            unpersisted_identities: IdentifierArray::new(report.unpersisted_identities.clone()),
            identities_attempted: saturating_count(report.identities_attempted),
            is_complete: report.is_complete(),
            reached_none: report.is_fully_degraded(),
        }
    }
}

/// Fetch and apply the public contact requests, received and sent, of every
/// identity of the wallet, as
/// [`platform_wallet_sync_contact_requests`](crate::dashpay::platform_wallet_sync_contact_requests)
/// does, and say which identities the read did not cover
/// (`DashPayView::sync_contact_requests_reporting`).
///
/// Writes the incoming requests that were not known before to `out_requests`.
/// They are real whatever else failed. Release the array with
/// `platform_wallet_contact_request_handle_array_free` and each handle with
/// `contact_request_destroy`. Writes what was reached to `out_report`.
///
/// It succeeds whenever the read ran, also when not one identity could be read:
/// `reached_none` says so, where the other export returns an error. An error
/// here means that no read ran.
///
/// Identities loaded after the call began were not tried. The report has only
/// the number of those that were, so list the wallet's identities before the
/// call, and take as read those that are in none of the three lists.
///
/// Both outputs are reset to empty first.
///
/// # Safety
/// `out_requests` and `out_report` must be valid, writable pointers.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_sync_contact_requests_reporting(
    wallet_handle: Handle,
    out_requests: *mut ContactRequestHandleArray,
    out_report: *mut ContactSyncReportFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_requests);
    check_ptr!(out_report);
    unsafe {
        *out_requests = ContactRequestHandleArray::empty();
        *out_report = ContactSyncReportFFI::empty();
    }
    if let Err(result) = ensure_not_on_runtime("contact request sync") {
        return result;
    }

    // Read outside the registry guard: held across the wait it would stall
    // `platform_wallet_destroy`
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity = unwrap_option_or_return!(option);
    let result =
        block_on_worker(async move { identity.dashpay().sync_contact_requests_reporting().await });
    let report = unwrap_result_or_return!(result);
    let reached = ContactSyncReportFFI::new(&report);
    let requests = ContactRequestHandleArray::from_requests(report.requests);
    unsafe {
        *out_report = reached;
        *out_requests = requests;
    }
    PlatformWalletFFIResult::ok()
}

/// Free the lists of a report that
/// [`platform_wallet_sync_contact_requests_reporting`] wrote. The report is
/// left with empty lists, so a second call does nothing.
///
/// # Safety
/// `report` must be null or point to such a report, whose lists nobody else
/// freed.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contact_sync_report_free(
    report: *mut ContactSyncReportFFI,
) {
    if report.is_null() {
        return;
    }
    let report = unsafe { &mut *report };
    for identities in [
        &mut report.failed_identities,
        &mut report.degraded_identities,
        &mut report.unpersisted_identities,
    ] {
        unsafe { platform_wallet_identifier_array_free(identities) };
    }
}

#[cfg(test)]
mod tests;
