//! FFI bindings for a transfer or withdrawal from Platform addresses held to
//! the fee its user approved, and for the preflight that shows that fee for a
//! transfer.

use std::os::raw::c_char;

use platform_wallet::wallet::platform_addresses::{InputSelection, TransferPreflight};
use platform_wallet::PlatformWalletError;
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle, VTableSigner};

use super::transfer::{transfer, TRANSFER_OPERATION, TRANSFER_PANIC_GUIDANCE};
use super::withdrawal::{
    classify_preflight_error, withdraw_with_mnemonic_resolver, PreflightOutcome,
    WITHDRAWAL_OPERATION, WITHDRAWAL_PANIC_GUIDANCE,
};
use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::platform_address_types::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::{guarded_write, WritePanic};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;
use std::ptr;

/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`], refused
/// when it would keep more for its fee than `max_fee_credits`: the highest
/// `fee_reserve` the transfer may have, the figure
/// [`platform_address_wallet_preflight_transfer_with_p2pqkh`] showed.
///
/// The limit is checked once the inputs are known and before anything is
/// signed. A transfer whose inputs or protocol version changed since the fee
/// was shown (credits arrived on a P2PQKH address, the network began charging
/// the archive fee) is refused with `ErrorAddressFeeAboveLimit` (116), whose
/// message is `{"feeCredits":<u64>,"maxFeeCredits":<u64>}`, and
/// `payment_delivery` `NotSent`: nothing was signed or sent. The host shows
/// the fee and sends again with it as the limit once the user accepts it.
///
/// With `Explicit` inputs the fee of the named inputs is held to the limit; a
/// named P2PQKH input the wallet does not hold is refused with
/// `ErrorInvalidParameter`, as its fee cannot be worked out.
///
/// Everything else, the handles, `out_changeset` and the refusals for an
/// earlier operation included, is as on
/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`].
///
/// # Safety
/// As [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`].
///
/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`]: super::platform_address_wallet_transfer_typed_with_mnemonic_resolver
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        TRANSFER_OPERATION,
        WritePanic::maybe_sent(TRANSFER_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            transfer_typed_within_fee_limit(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                outputs,
                outputs_count,
                fee_strategy,
                fee_strategy_count,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result, its step carries no wait and
/// `proved_by_later_read`: only a proved block that holds the write's own transition, with
/// result code 0, shows that it executed, so the read pins this call's transition.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TRANSFER_OPERATION,
        WritePanic::maybe_sent(TRANSFER_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            transfer_typed_within_fee_limit(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                outputs,
                outputs_count,
                fee_strategy,
                fee_strategy_count,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn transfer_typed_within_fee_limit(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_changeset);
    *out_changeset = PlatformAddressChangeSetFFI::empty();
    check_ptr!(mnemonic_resolver_handle);
    let decode_inputs = || match input_type {
        InputSelectionType::Auto => Ok(InputSelection::Auto),
        InputSelectionType::Explicit => {
            parse_typed_explicit_inputs(explicit_inputs, explicit_inputs_count)
                .map(InputSelection::Explicit)
                .map_err(PlatformWalletFFIResult::from)
        }
        InputSelectionType::ExplicitWithNonces => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "this transfer fetches the nonces of its inputs: use Explicit or Auto",
        )),
    };
    transfer(
        handle,
        account_index,
        decode_inputs,
        || parse_destination_credits(outputs, outputs_count).map_err(PlatformWalletFFIResult::from),
        fee_strategy,
        fee_strategy_count,
        signer_address_handle,
        Some(mnemonic_resolver_handle),
        Some(max_fee_credits),
        out_changeset,
        evidence,
    )
}

/// Preflight the transfer
/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`] makes
/// with `Auto` to `outputs`, without signing or sending anything: how many
/// addresses it would draw from, the fee it would keep, and the most it could
/// send.
///
/// Runs the selection the transfer itself runs, on the balances Platform
/// holds, with the account's P2PQKH addresses counted beside its P2PKH ones.
/// No mnemonic is read: the wallet knows which P2PQKH addresses its seed
/// signs for. `signer_address_handle` is the signer the transfer will be
/// given; it is asked which P2PKH addresses it can sign for and signs
/// nothing. While the network is below protocol version 16 no P2PQKH address
/// is counted.
///
/// `fee_strategy` is the transfer's: `DeductFromInput(0)` (also when none is
/// given) or `ReduceOutput(0)`.
///
/// Outcomes:
/// - The outputs can be funded: `out` has `can_transfer = true`, the fee
///   reserve, the input counts and `max_sendable`, and the call returns
///   [`PlatformWalletFFIResult::ok`].
/// - The account cannot fund them (an amount above what it holds, below the
///   minimum, more inputs than one transition takes): `out` has
///   `can_transfer = false` and `max_sendable`, and the call returns a
///   **Success-coded** result whose `message` is the reason.
/// - The account has nothing to spend from, or a retryable network failure
///   kept the balances from being read: `out` is all `0` and `false`, with a
///   **Success-coded** result whose `message` is the reason.
/// - The network does not pay the type of an output's address: an FFI error
///   with `payment_delivery` `NotSent`, and `out` untouched. A type it no
///   longer credits carries `consensus_code` 10830; a type it does not have
///   yet is `ErrorProtocolVersionNotActive` (70), or
///   `ErrorSdkPinnedBelowProtocolVersion` (75) for an SDK pinned below it.
/// - Called from inside a wallet callback: refused with
///   `ErrorWalletOperation` and `out` untouched.
/// - A structural failure (bad handle, malformed output, a fee strategy the
///   automatic selection does not take, non-retryable SDK error) is an FFI
///   error and leaves `out` untouched.
///
/// # Safety
/// - `outputs` must point to `outputs_count` valid
///   [`PlatformAddressDestinationCreditFFI`] values, each destination's bytes
///   readable for its length for the duration of the call.
/// - `fee_strategy` must point to `fee_strategy_count` valid steps, or be
///   null when the count is 0.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` that outlives this call.
/// - `out` must be a valid, non-null, writable `*mut TransferPreflightFFI`.
///
/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`]: super::platform_address_wallet_transfer_typed_with_mnemonic_resolver
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_preflight_transfer_with_p2pqkh(
    handle: Handle,
    account_index: u32,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out: *mut TransferPreflightFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out);
    check_ptr!(signer_address_handle);

    // `block_on_worker` re-raises a worker's panic here.
    catch_panic_to_code(
        "platform address transfer preflight",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was signed or sent; the preflight can be retried.",
        || {
            if let Err(result) = ensure_not_on_runtime("transfer preflight") {
                return result;
            }
            let output_map =
                unwrap_result_or_return!(parse_destination_credits(outputs, outputs_count));
            let fee = parse_fee_strategy(fee_strategy, fee_strategy_count);
            let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.clone());
            let wallet = unwrap_option_or_return!(option);
            // Worker thread: the balance read verifies a GroveDB proof.
            let signer_addr = signer_address_handle as usize;
            let result = block_on_worker(async move {
                let address_signer: &VTableSigner =
                    unsafe { &*(signer_addr as *const VTableSigner) };
                wallet
                    .preflight_transfer_with_held_p2pqkh(
                        account_index,
                        &output_map,
                        &fee,
                        address_signer,
                    )
                    .await
            });
            write_transfer_preflight(result, out)
        },
    )
}

/// Writes the wallet's answer for a transfer into `out`.
///
/// # Safety
/// `out` must be valid and writable.
unsafe fn write_transfer_preflight(
    result: Result<TransferPreflight, PlatformWalletError>,
    out: *mut TransferPreflightFFI,
) -> PlatformWalletFFIResult {
    let cannot = |max_sendable| TransferPreflightFFI {
        can_transfer: false,
        fee_reserve: 0,
        input_count: 0,
        p2pqkh_input_count: 0,
        max_sendable,
    };
    match result {
        Ok(TransferPreflight {
            plan: Ok(plan),
            max_sendable,
        }) => {
            *out = TransferPreflightFFI {
                can_transfer: true,
                fee_reserve: plan.fee_reserve,
                input_count: plan.inputs.len() as u32,
                p2pqkh_input_count: plan
                    .inputs
                    .keys()
                    .filter(|address| address.is_p2pqkh())
                    .count() as u32,
                max_sendable,
            };
            PlatformWalletFFIResult::ok()
        }
        // The policy of the withdrawal preflights, for a refused plan as for a
        // refused call: "cannot fund" and "cannot confirm right now" are
        // answers, anything else is an error.
        Ok(TransferPreflight {
            plan: Err(refusal),
            max_sendable,
        }) => match classify_preflight_error(&refusal) {
            PreflightOutcome::DisabledWithReason => {
                *out = cannot(max_sendable);
                // A structure rule's own text, without the names of the errors that carry it.
                let reason = refusal
                    .consensus_error()
                    .map_or_else(|| refusal.to_string(), |rule| rule.to_string());
                PlatformWalletFFIResult::success_with_message(reason)
            }
            PreflightOutcome::Structural => refusal.into(),
        },
        Err(err) => match classify_preflight_error(&err) {
            PreflightOutcome::DisabledWithReason => {
                *out = cannot(0);
                PlatformWalletFFIResult::success_with_message(err.to_string())
            }
            PreflightOutcome::Structural => err.into(),
        },
    }
}

/// [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`] with
/// `Auto`, refused when its plan would keep more for the transition fee than
/// `max_fee_credits`: the highest `estimated_fee` the withdrawal may have, the
/// figure [`platform_address_wallet_preflight_withdrawal_with_p2pqkh`] showed.
///
/// The plan is made again from the balances Platform holds when the
/// withdrawal runs. One that changed since the fee was shown is refused before
/// anything is signed, with `ErrorAddressFeeAboveLimit` (116), whose message is
/// `{"feeCredits":<u64>,"maxFeeCredits":<u64>}`, and `payment_delivery`
/// `NotSent`. The refusals for an earlier operation are those of the
/// withdrawal without a limit.
///
/// # Safety
/// As [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`].
///
/// [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`]: super::platform_address_wallet_withdraw_to_address_with_mnemonic_resolver
/// [`platform_address_wallet_preflight_withdrawal_with_p2pqkh`]: super::platform_address_wallet_preflight_withdrawal_with_p2pqkh
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver(
    handle: Handle,
    account_index: u32,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            withdraw_to_address_within_fee_limit(
                handle,
                account_index,
                core_address,
                core_fee_per_byte,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result, its step carries no wait and
/// `proved_by_later_read`: only a proved block that holds the write's own transition, with
/// result code 0, shows that it executed, so the read pins this call's transition.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    account_index: u32,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            withdraw_to_address_within_fee_limit(
                handle,
                account_index,
                core_address,
                core_fee_per_byte,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn withdraw_to_address_within_fee_limit(
    handle: Handle,
    account_index: u32,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_changeset);
    *out_changeset = PlatformAddressChangeSetFFI::empty();

    withdraw_with_mnemonic_resolver(
        handle,
        account_index,
        || Ok(InputSelection::Auto),
        core_address,
        core_fee_per_byte,
        // The planner owns the fee strategy for a wallet-chosen input set.
        std::ptr::null(),
        0,
        signer_address_handle,
        mnemonic_resolver_handle,
        Some(max_fee_credits),
        out_changeset,
        evidence,
    )
}

/// [`platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver`],
/// refused when its plan would keep more for the transition fee than
/// `max_fee_credits`: the highest `estimated_fee` the withdrawal may have, the
/// figure [`platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh`]
/// showed. Refused as on
/// [`platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver`].
///
/// # Safety
/// As [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`].
///
/// [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`]: super::platform_address_wallet_withdraw_to_address_with_mnemonic_resolver
/// [`platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver`]: super::platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver
/// [`platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh`]: super::platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            withdraw_amount_to_address_within_fee_limit(
                handle,
                account_index,
                amount,
                core_address,
                core_fee_per_byte,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result, its step carries no wait and
/// `proved_by_later_read`: only a proved block that holds the write's own transition, with
/// result code 0, shows that it executed, so the read pins this call's transition.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            withdraw_amount_to_address_within_fee_limit(
                handle,
                account_index,
                amount,
                core_address,
                core_fee_per_byte,
                max_fee_credits,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn withdraw_amount_to_address_within_fee_limit(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    max_fee_credits: u64,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_changeset);
    *out_changeset = PlatformAddressChangeSetFFI::empty();

    withdraw_with_mnemonic_resolver(
        handle,
        account_index,
        || Ok(InputSelection::AutoForAmount(amount)),
        core_address,
        core_fee_per_byte,
        // The planner owns the fee strategy for a wallet-chosen input set.
        std::ptr::null(),
        0,
        signer_address_handle,
        mnemonic_resolver_handle,
        Some(max_fee_credits),
        out_changeset,
        evidence,
    )
}

#[cfg(test)]
mod tests;
