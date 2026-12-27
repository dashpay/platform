//! FFI bindings for identity → Core address withdrawal driven by an
//! external `SignerHandle`.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::str::FromStr;

use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dashcore::Address as DashAddress;
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::*;
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// Returns the Core fee rate, in duffs per byte, a credit withdrawal pays
/// when its caller does not choose one: the rate identity withdrawals and
/// masternode reward claims pay, and the one hosts should pass to Platform
/// address and shielded withdrawals (and their preflights) unless the user
/// picks another. From protocol version 14 the Core fee is taken out of the
/// withdrawn amount. Platform accepts only a non-zero Fibonacci rate, so this
/// is not the wallet's own Core fee rate
/// (`core_wallet_default_fee_rate_sat_per_kb`).
#[no_mangle]
pub extern "C" fn platform_wallet_default_withdrawal_core_fee_per_byte() -> u32 {
    DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE
}

/// Withdraw `amount` credits from `identity_id`, an identity the wallet
/// manages, to a Dash address.
///
/// The withdrawal is a pending operation of the wallet
/// (`platform_wallet_manager_pending_operations`): its signed bytes are
/// kept before they are first sent, the same bytes are sent again after a
/// restart, and the host hears through `on_pending_operation_resolved_fn`
/// when its outcome is proved. So besides its own errors it answers:
///
/// - `ErrorPendingOperationInProgress` (101): an earlier withdrawal of this
///   identity was sent and its outcome is not known yet. Nothing was
///   signed.
/// - `ErrorEarlierOperationExecuted` (102): an earlier withdrawal of this
///   identity turns out to have executed. Nothing was signed; calling again
///   withdraws again.
/// - `ErrorPendingOperationStore` (103): the operation could not be
///   recorded, so nothing was sent.
///
/// An error whose delivery class is "maybe sent" usually leaves the
/// operation open: the host must not withdraw again on its own, and a
/// second call is refused with 101 until the first is resolved. The class
/// does not say whether the record is open: a withdrawal proved to have
/// failed in a block, or proved unable to execute, carries the same class,
/// and its record is closed unless the proved balance is still to be
/// stored. The pending-operations list says which.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_withdraw_credits_with_signer(
    wallet_handle: Handle,
    identity_id: *const u8,
    amount: u64,
    to_address: *const c_char,
    signer_handle: *mut SignerHandle,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(to_address);

    let id = unwrap_result_or_return!(read_identifier(identity_id));

    let to_address_str = unwrap_result_or_return!(CStr::from_ptr(to_address).to_str()).to_string();

    let to_address_unchecked = unwrap_result_or_return!(DashAddress::from_str(&to_address_str));

    let signer_addr = signer_handle as usize;

    let wallet =
        unwrap_option_or_return!(PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |w| w.clone()));
    let to_address_parsed =
        unwrap_result_or_return!(to_address_unchecked.require_network(wallet.platform().network()));
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        wallet
            .withdraw_identity_credits(&id, amount, &to_address_parsed, signer, None)
            .await
    });
    unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}
