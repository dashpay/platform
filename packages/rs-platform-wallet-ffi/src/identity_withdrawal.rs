//! FFI bindings for identity → Core address withdrawal driven by an
//! external `SignerHandle`.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;
use std::str::FromStr;

use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dashcore::Address as DashAddress;
use dpp::withdrawal::withdrawal_reserve;
use dpp::ProtocolError;
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::manager_diagnostics::invalid_manager_handle;
use crate::pending_operations::PENDING_OPERATION_PANIC_GUIDANCE;
use crate::runtime::block_on_worker;
use crate::types::*;
use crate::wait_result::{guarded_write, keep, WritePanic};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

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

/// What a credit withdrawal of an identity may be
/// ([`platform_wallet_manager_identity_withdrawal_amounts`]), in credits.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IdentityWithdrawalAmountsFFI {
    /// The smallest withdrawal Platform accepts, whatever the balance. It
    /// includes the Core fee, which is taken out of the amount.
    pub minimum: u64,
    /// The largest withdrawal the balance allows, a whole number of duffs;
    /// valid only when `has_maximum`.
    pub maximum: u64,
    /// `false` while the balance does not cover `minimum` and `fee_reserve`:
    /// no withdrawal is possible.
    pub has_maximum: bool,
    /// What the identity has to hold beside the amount, for the withdrawal's
    /// own fee.
    pub fee_reserve: u64,
}

/// What a withdrawal from an identity that holds `balance_credits` may be, at
/// the Core fee rate identity withdrawals and masternode claims pay and
/// without a raised Platform fee, which no withdrawal export takes. Local:
/// the host reads the balance first. The identity need not belong to a wallet;
/// a masternode's owner identity (tracked or wallet-owned) follows the same
/// rules.
///
/// Advice for a form, not a check: the withdrawal calls do not refuse an
/// amount outside it, and the node does so only after the withdrawal was
/// signed and sent.
///
/// # Safety
/// `out` must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_identity_withdrawal_amounts(
    manager_handle: Handle,
    balance_credits: u64,
    out: *mut IdentityWithdrawalAmountsFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out);
    *out = IdentityWithdrawalAmountsFFI::default();
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
        manager.identity_withdrawal_amounts(balance_credits)
    });
    let Some(amounts) = option else {
        return invalid_manager_handle();
    };
    let amounts = unwrap_result_or_return!(amounts);
    *out = IdentityWithdrawalAmountsFFI {
        minimum: amounts.minimum,
        maximum: amounts.maximum.unwrap_or_default(),
        has_maximum: amounts.maximum.is_some(),
        fee_reserve: amounts.fee_reserve,
    };
    PlatformWalletFFIResult::ok()
}

/// What a credit withdrawal pays out on Core
/// ([`platform_wallet_manager_withdrawal_payout`]), in credits.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WithdrawalPayoutFFI {
    /// The Core fee taken out of the amount. 0 before protocol version 14,
    /// where the payout keeps the whole amount.
    pub core_fee: u64,
    /// What arrives at the Core address, a whole number of duffs. 0 when the
    /// amount does not cover `core_fee`.
    pub payout: u64,
    /// The smallest withdrawal Platform accepts at this rate, the Core fee
    /// included where it comes out of the amount. A smaller amount is refused
    /// even where `payout` is not 0.
    pub minimum: u64,
}

/// What a withdrawal of `amount_credits` at `core_fee_per_byte` pays out on
/// Core, by the rules of the protocol version the SDK runs at. The same for an
/// identity's credits, a masternode's, a Platform address's and the private
/// balance's. An identity withdrawal and a masternode claim always pay
/// `platform_wallet_default_withdrawal_core_fee_per_byte`, which a rate of 0
/// means here, as it does in a Platform address withdrawal. Local.
///
/// It names the smallest withdrawal but checks neither the balance, the
/// largest withdrawal nor the rate:
/// `platform_wallet_manager_identity_withdrawal_amounts` and the preflights of
/// the other withdrawals do. Platform's own fee is not part of it.
///
/// # Safety
/// `out` must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_withdrawal_payout(
    manager_handle: Handle,
    amount_credits: u64,
    core_fee_per_byte: u32,
    out: *mut WithdrawalPayoutFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out);
    *out = WithdrawalPayoutFFI::default();
    let Some(platform_version) = PLATFORM_WALLET_MANAGER_STORAGE
        .with_item(manager_handle, |manager| manager.sdk().version())
    else {
        return invalid_manager_handle();
    };
    let core_fee_per_byte = match core_fee_per_byte {
        0 => DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
        rate => rate,
    };
    let reserve = unwrap_result_or_return!(withdrawal_reserve(
        amount_credits,
        core_fee_per_byte,
        platform_version
    )
    .map_err(ProtocolError::from));
    *out = WithdrawalPayoutFFI {
        core_fee: reserve.core_fee_credits(),
        payout: reserve.output_credits(),
        minimum: reserve.minimum_reserved_amount,
    };
    PlatformWalletFFIResult::ok()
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
/// - `ErrorUnknown` (99), classed as not sent and not retryable, with a
///   message that says to check the balance: an earlier withdrawal of this
///   identity was closed by this call with nothing to show whether it
///   executed. Nothing was signed. The refusal is made once; calling again
///   withdraws.
///
/// A panic in the call, where panics unwind, is reported as
/// `ErrorTransactionBroadcastUnconfirmed` (20), maybe sent. Check the
/// pending-operations list for a record and its outcome. A record that is
/// only dispatched does not establish whether the withdrawal was sent: it is
/// marked so before the first send, and a panic can come in between.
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
    guarded_write(
        "platform_wallet_withdraw_credits_with_signer",
        WritePanic::maybe_sent(PENDING_OPERATION_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            withdraw_credits(
                wallet_handle,
                identity_id,
                amount,
                to_address,
                signer_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_withdraw_credits_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the write's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read (the nonce it signed is used and Platform stores a withdrawal
/// document with its amount and script),
/// which does not tell this call's transition from another that leaves the same state.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_withdraw_credits_with_signer_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const u8,
    amount: u64,
    to_address: *const c_char,
    signer_handle: *mut SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_withdraw_credits_with_signer",
        WritePanic::maybe_sent(PENDING_OPERATION_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            withdraw_credits(
                wallet_handle,
                identity_id,
                amount,
                to_address,
                signer_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_withdraw_credits_with_signer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
unsafe fn withdraw_credits(
    wallet_handle: Handle,
    identity_id: *const u8,
    amount: u64,
    to_address: *const c_char,
    signer_handle: *mut SignerHandle,
    evidence: &mut WaitEvidence,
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
    keep(evidence, unwrap_result_or_return!(result));
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::{mock_manager, mock_manager_over, noop_persister};
    use dpp::version::PlatformVersion;

    /// The payout of `amount` at `rate`, by the rules of `protocol_version`.
    fn payout_at(protocol_version: u32, amount: u64, rate: u32) -> WithdrawalPayoutFFI {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(protocol_version).expect("protocol version"))
            .build()
            .expect("mock sdk");
        let manager =
            PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager_over(sdk, noop_persister()));
        let mut out = WithdrawalPayoutFFI::default();
        let result =
            unsafe { platform_wallet_manager_withdrawal_payout(manager, amount, rate, &mut out) };
        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(manager));
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        out
    }

    #[test]
    fn should_hand_over_the_core_fee_what_arrives_and_the_smallest_withdrawal() {
        let latest = PlatformVersion::latest().protocol_version;
        for (amount, payout) in [
            // The smallest withdrawal: 0.0002836 DASH withdrawn, 0.00001 DASH arrives.
            (28_360_000, 1_000_000),
            (1_000_000_999, 972_640_000),
            // Covers the fee, and is still below the smallest withdrawal.
            (28_000_000, 640_000),
            // Too small to pay the fee.
            (27_359_999, 0),
        ] {
            let expected = WithdrawalPayoutFFI {
                core_fee: 27_360_000,
                payout,
                minimum: 28_360_000,
            };
            assert_eq!(payout_at(latest, amount, 144), expected, "{amount}");
        }
    }

    /// A Platform address withdrawal reads 0 as the default rate, so its preview has to as well.
    #[test]
    fn should_read_a_rate_of_zero_as_the_default_rate() {
        let latest = PlatformVersion::latest().protocol_version;
        let default_rate = platform_wallet_default_withdrawal_core_fee_per_byte();
        assert_eq!(
            payout_at(latest, 28_360_000, 0),
            payout_at(latest, 28_360_000, default_rate)
        );
    }

    #[test]
    fn should_pay_out_the_whole_amount_before_the_core_fee_comes_out_of_it() {
        let expected = WithdrawalPayoutFFI {
            core_fee: 0,
            payout: 1_000_000_000,
            minimum: 1_000_000,
        };
        assert_eq!(payout_at(13, 1_000_000_000, 144), expected);
    }

    #[test]
    fn should_refuse_a_payout_without_a_manager() {
        let mut out = WithdrawalPayoutFFI {
            core_fee: 7,
            payout: 7,
            minimum: 7,
        };
        let result =
            unsafe { platform_wallet_manager_withdrawal_payout(0, 28_360_000, 144, &mut out) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert_eq!(out, WithdrawalPayoutFFI::default());
    }

    #[test]
    fn should_hand_over_what_a_balance_can_withdraw() {
        let manager = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let amounts = |manager, balance| {
            let mut out = IdentityWithdrawalAmountsFFI {
                minimum: 7,
                maximum: 7,
                has_maximum: true,
                fee_reserve: 7,
            };
            let result = unsafe {
                platform_wallet_manager_identity_withdrawal_amounts(manager, balance, &mut out)
            };
            (result.code, out)
        };
        let expected = IdentityWithdrawalAmountsFFI {
            minimum: 28_360_000,
            maximum: 1_600_000_000,
            has_maximum: true,
            fee_reserve: 400_000_000,
        };

        assert_eq!(
            amounts(manager, 2_000_000_000),
            (PlatformWalletFFIResultCode::Success, expected)
        );
        assert_eq!(
            amounts(manager, 400_000_001),
            (
                PlatformWalletFFIResultCode::Success,
                IdentityWithdrawalAmountsFFI {
                    maximum: 0,
                    has_maximum: false,
                    ..expected
                }
            )
        );
        assert_eq!(
            amounts(0, 2_000_000_000),
            (
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
                IdentityWithdrawalAmountsFFI::default()
            )
        );
        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(manager));
    }
}
