//! FFI bindings for the shielded payments a wallet identity received in its
//! own account, each with the contact whose address was paid
//! (`platform_wallet::wallet::shielded::received_payments`).
//!
//! Rust decides everything: which notes are payments, whose address each was
//! paid to, and which cannot be spent alone. These exports resolve the
//! handles, call the wallet and flatten what it returns.

use std::ptr;

use dpp::prelude::Identifier;
use platform_wallet::{PaidShieldedAddress, ReceivedShieldedPayment, ReceivedShieldedPayments};

use crate::check_ptr;
use crate::dpns_marketplace::publish_array;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{ensure_not_on_runtime, runtime};
use crate::shielded_send::resolve_wallet_and_coordinator;
use crate::shielded_sync::catch_query_panic;
use crate::shielded_tip::map_identity_balance_error;
use crate::types::read_identifier;

const OPERATION: &str = "received shielded payments";

/// Whom the identity gave the address a payment was paid to
/// (`PaidShieldedAddress`). It names who was given the address, not who paid:
/// anyone who has learned an address can pay it.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PaidShieldedAddressFFI {
    /// An address no contact request carried, as the one the identity's
    /// profile publishes: a tip.
    #[default]
    Other = 0,
    /// The address the identity gave the contact `contact_id` names.
    OfContact = 1,
    /// An address the identity gave a contact, which the wallet cannot name:
    /// the requests the identity sent were not all read since the app started
    /// (`platform_wallet_sync_private_contact_requests_v2`), or a newer request
    /// took the place of the one that carried it.
    OfUnknownContact = 2,
}

/// One payment an identity received in its own shielded account. Plain data:
/// the array that holds it is what is released.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReceivedShieldedPaymentFFI {
    /// The commitment of the note that holds the payment: one of the
    /// `note_cmxs` of its shielded activity entry.
    pub note_commitment: [u8; 32],
    /// Whom the address it was paid to was given to.
    pub paid_to: PaidShieldedAddressFFI,
    /// The contact's identity id; zero unless `paid_to` is `OfContact`.
    pub contact_id: [u8; 32],
    /// What was paid, in credits.
    pub credits: u64,
    /// The height the scan had reached when it found the payment. The payment
    /// is in that block or an earlier one: not the height it was made at.
    pub seen_at_height: u64,
    /// When the wallet first saw the payment, in milliseconds since the Unix
    /// epoch; 0 when it does not know, as for what a restored wallet's first
    /// scan finds.
    pub first_seen_ms: u64,
    /// Whether the scan saw it spent.
    pub is_spent: bool,
    /// Whether it cannot be spent on its own: a shielded transfer of it alone
    /// would cost at least what it holds.
    pub needs_others_to_spend: bool,
}

impl From<ReceivedShieldedPayment> for ReceivedShieldedPaymentFFI {
    fn from(payment: ReceivedShieldedPayment) -> Self {
        let (paid_to, contact_id) = match payment.paid_to {
            PaidShieldedAddress::Other => (PaidShieldedAddressFFI::Other, [0; 32]),
            PaidShieldedAddress::OfContact(contact) => {
                (PaidShieldedAddressFFI::OfContact, contact.to_buffer())
            }
            PaidShieldedAddress::OfUnknownContact => {
                (PaidShieldedAddressFFI::OfUnknownContact, [0; 32])
            }
        };
        Self {
            note_commitment: payment.note_commitment,
            paid_to,
            contact_id,
            credits: payment.credits,
            seen_at_height: payment.seen_at_height,
            first_seen_ms: payment.first_seen_ms.unwrap_or(0),
            is_spent: payment.is_spent,
            needs_others_to_spend: payment.needs_others_to_spend,
        }
    }
}

/// The shielded payments an identity received. Release it with
/// [`platform_wallet_received_shielded_payments_free`].
#[repr(C)]
#[derive(Debug)]
pub struct ReceivedShieldedPaymentsFFI {
    /// The payments, the one found last in the note tree first; null when
    /// `count` is 0.
    pub payments: *mut ReceivedShieldedPaymentFFI,
    pub count: usize,
    /// The fee, in credits, of a shielded transfer that spends one payment:
    /// what `needs_others_to_spend` compares with.
    pub lone_transfer_fee: u64,
    /// What a shielded transfer of all the account can send now would deliver,
    /// in credits, its fee taken: 0 when the fee takes all of it, when pending
    /// spends hold the notes, and while the account is not proved. Plan the
    /// transfer (`platform_wallet_manager_shielded_plan_spend` with
    /// `sweep_all`) for the exact amount and fee to confirm.
    ///
    /// Priced, as `lone_transfer_fee` is, at the protocol version the SDK
    /// builds at. While the network is verified to run another one (a pinned
    /// SDK, or a network newer than this SDK), a plan or a spend of it is
    /// refused with nothing sent.
    pub movable_credits: u64,
    /// The credits of the listed payments to an address given to a contact
    /// that are not spent.
    pub unspent_from_contacts: u64,
    /// Whether the account was scanned or restored. Until it was, an empty
    /// list does not mean that nothing was received.
    pub is_established: bool,
    /// Whether the seed proved in this session that the account is the
    /// identity's (`platform_wallet_manager_prepare_shielded_identity_address`).
    /// Until it did, only the payments to a known contact's address are
    /// listed.
    pub is_account_proved: bool,
    /// Whether the wallet can name the contact of every payment it found to an
    /// address given to one. While it cannot, a contact may have paid more than
    /// the payments listed as theirs: the others are listed as
    /// `PaidShieldedAddressFFI::OfUnknownContact`, and left out while the account
    /// is not proved. So do not say then that a contact paid nothing.
    pub is_every_contact_known: bool,
}

impl ReceivedShieldedPaymentsFFI {
    /// Nothing read, and nothing to release.
    pub const EMPTY: Self = Self {
        payments: ptr::null_mut(),
        count: 0,
        lone_transfer_fee: 0,
        movable_credits: 0,
        unspent_from_contacts: 0,
        is_established: false,
        is_account_proved: false,
        is_every_contact_known: false,
    };

    /// Flatten `received`. Allocates `payments`.
    fn from_received(received: ReceivedShieldedPayments) -> Self {
        let mut flat = Self {
            lone_transfer_fee: received.lone_transfer_fee,
            movable_credits: received.movable_credits,
            unspent_from_contacts: received.unspent_from_contacts,
            is_established: received.is_established,
            is_account_proved: received.is_account_proved,
            is_every_contact_known: received.is_every_contact_known,
            ..Self::EMPTY
        };
        let rows: Vec<ReceivedShieldedPaymentFFI> =
            received.payments.into_iter().map(Into::into).collect();
        unsafe { publish_array(rows, &mut flat.payments, &mut flat.count) };
        flat
    }
}

/// Read the shielded payments the wallet identity `identity_id_bytes` received
/// in its own account, spent ones included, each with the contact whose
/// address was paid (`PlatformWallet::received_shielded_payments_now`). Reads
/// local state only; the change of the account's own spends is left out.
///
/// The contact is whom the address was given to, not who paid. After an app
/// start the wallet knows the address of the newest request to each contact
/// from what the host restored, and those of earlier requests through a key
/// exchange once `platform_wallet_sync_private_contact_requests_v2` has run.
/// Of the older request kinds only the newest request's address is kept.
///
/// `out_payments` is emptied on entry and written only on success. Waits at
/// most 100 ms for the wallet, as
/// `platform_wallet_manager_shielded_identity_balance` does, and like it first
/// for a `platform_wallet_manager_configure_shielded` that runs, however long
/// that takes: make the call off the UI thread. The result codes and their
/// meaning are the same too: `ErrorShieldedBalanceBusy` (87) says to
/// keep what was read last and read again later, `ErrorIdentityNotFound` that
/// the wallet holds no such identity, and every other one is a failure to show.
///
/// # Safety
/// - `wallet_id_bytes` and `identity_id_bytes` must point to 32 readable bytes.
/// - `out_payments` must point to a writable `ReceivedShieldedPaymentsFFI`. It
///   is overwritten without being released.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_received_shielded_payments(
    handle: Handle,
    wallet_id_bytes: *const u8,
    identity_id_bytes: *const u8,
    out_payments: *mut ReceivedShieldedPaymentsFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_payments);
    *out_payments = ReceivedShieldedPaymentsFFI::EMPTY;
    check_ptr!(wallet_id_bytes);
    check_ptr!(identity_id_bytes);
    let mut wallet_id = [0u8; 32];
    ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32);
    let identity_id: Identifier = match read_identifier(identity_id_bytes) {
        Ok(id) => id,
        Err(e) => return e.into(),
    };
    if let Err(result) = ensure_not_on_runtime(OPERATION) {
        return result;
    }
    let mut received = None;
    let result = catch_query_panic(OPERATION, || {
        let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
            Ok(value) => value,
            Err(result) => return result,
        };
        let read =
            runtime().block_on(wallet.received_shielded_payments_now(&coordinator, &identity_id));
        match read {
            Ok(value) => {
                received = Some(value);
                PlatformWalletFFIResult::ok()
            }
            Err(e) => map_identity_balance_error(e, OPERATION),
        }
    });
    if let Some(received) = received {
        *out_payments = ReceivedShieldedPaymentsFFI::from_received(received);
    }
    result
}

/// Release what [`platform_wallet_manager_received_shielded_payments`] wrote,
/// and empty it. A no-op on null and on one already released.
///
/// # Safety
/// `payments` must be null or point to a struct that function wrote, whose
/// `payments` and `count` the caller did not change.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_received_shielded_payments_free(
    payments: *mut ReceivedShieldedPaymentsFFI,
) {
    if payments.is_null() {
        return;
    }
    let received = ptr::replace(payments, ReceivedShieldedPaymentsFFI::EMPTY);
    if !received.payments.is_null() && received.count > 0 {
        let rows = ptr::slice_from_raw_parts_mut(received.payments, received.count);
        drop(Box::from_raw(rows));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payment(
        paid_to: PaidShieldedAddress,
        first_seen_ms: Option<u64>,
    ) -> ReceivedShieldedPayment {
        ReceivedShieldedPayment {
            paid_to,
            credits: 123_000_000,
            note_commitment: [0xC1; 32],
            seen_at_height: 77,
            first_seen_ms,
            is_spent: true,
            needs_others_to_spend: true,
        }
    }

    #[test]
    fn should_flatten_and_release_the_payments() {
        let contact = Identifier::from([0x22; 32]);
        let mut flat = ReceivedShieldedPaymentsFFI::from_received(ReceivedShieldedPayments {
            is_established: true,
            is_account_proved: true,
            is_every_contact_known: true,
            lone_transfer_fee: 5,
            movable_credits: 6,
            unspent_from_contacts: 7,
            payments: vec![
                payment(PaidShieldedAddress::OfContact(contact), Some(1_700)),
                payment(PaidShieldedAddress::OfUnknownContact, None),
                payment(PaidShieldedAddress::Other, None),
            ],
        });
        assert_eq!((flat.count, flat.lone_transfer_fee), (3, 5));
        assert_eq!((flat.movable_credits, flat.unspent_from_contacts), (6, 7));
        assert!(flat.is_established && flat.is_account_proved && flat.is_every_contact_known);
        let rows = unsafe { std::slice::from_raw_parts(flat.payments, flat.count) };
        let expected = ReceivedShieldedPaymentFFI {
            note_commitment: [0xC1; 32],
            paid_to: PaidShieldedAddressFFI::OfContact,
            contact_id: [0x22; 32],
            credits: 123_000_000,
            seen_at_height: 77,
            first_seen_ms: 1_700,
            is_spent: true,
            needs_others_to_spend: true,
        };
        assert_eq!(rows[0], expected);
        for (row, paid_to) in [
            (rows[1], PaidShieldedAddressFFI::OfUnknownContact),
            (rows[2], PaidShieldedAddressFFI::Other),
        ] {
            assert_eq!(
                row,
                ReceivedShieldedPaymentFFI {
                    paid_to,
                    contact_id: [0; 32],
                    first_seen_ms: 0,
                    ..expected
                }
            );
        }
        for _ in 0..2 {
            unsafe { platform_wallet_received_shielded_payments_free(&mut flat) };
            assert!(flat.payments.is_null());
            assert_eq!(flat.count, 0);
        }
        unsafe { platform_wallet_received_shielded_payments_free(ptr::null_mut()) };
    }

    #[test]
    fn should_leave_the_output_empty_when_the_read_is_refused() {
        let id = [1u8; 32];
        let dirty = || ReceivedShieldedPaymentsFFI {
            lone_transfer_fee: 9,
            is_established: true,
            is_account_proved: true,
            is_every_contact_known: true,
            ..ReceivedShieldedPaymentsFFI::EMPTY
        };
        for (wallet, identity, code) in [
            (
                id.as_ptr(),
                id.as_ptr(),
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
            ),
            (
                ptr::null(),
                id.as_ptr(),
                PlatformWalletFFIResultCode::ErrorNullPointer,
            ),
            (
                id.as_ptr(),
                ptr::null(),
                PlatformWalletFFIResultCode::ErrorNullPointer,
            ),
        ] {
            let mut out = dirty();
            let mut result = unsafe {
                platform_wallet_manager_received_shielded_payments(
                    0xDEAD_BEEF,
                    wallet,
                    identity,
                    &mut out,
                )
            };
            assert_eq!(result.code, code);
            assert_eq!((out.count, out.lone_transfer_fee), (0, 0));
            assert!(out.payments.is_null() && !out.is_established);
            assert!(!out.is_account_proved && !out.is_every_contact_known);
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }
}
