//! FFI bindings for platform address withdrawal operations.

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::platform_address_types::*;
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use dashcore::address::NetworkUnchecked;
use dpp::address_funds::AddressFundsFeeStrategy;
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use platform_wallet::wallet::platform_addresses::{InputSelection, WithdrawalPlan};
use platform_wallet::PlatformWalletError;
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle, VTableSigner};
use std::os::raw::c_char;
use std::str::FromStr;

use super::parse_input_selection;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::{guarded_write, keep, WritePanic};
use rs_sdk_ffi::wait_result::WaitEvidence;
use std::ptr;

/// Withdraw platform credits to a Core L1 address.
///
/// The withdrawal is a pending operation of the wallet
/// (`platform_wallet_manager_pending_operations`): its signed bytes are kept
/// before they are first sent, the same bytes are sent again after a restart,
/// and the host hears through `on_pending_operation_resolved_fn` when its
/// outcome is proved. That the withdrawal executed is what is proved, not that
/// Core paid it out. While its outcome is not known it holds its account,
/// against another withdrawal, and the addresses it takes from, against every
/// spend of the wallet. So besides its own errors a withdrawal answers:
///
/// - `ErrorPendingOperationInProgress` (101): an earlier withdrawal from this
///   account, or an earlier spend from one of the named inputs, was sent and
///   its outcome is not known yet. When the wallet chooses the inputs, an
///   earlier spend from any address of the account counts, so that the same
///   withdrawal made again does not go out from other addresses. Nothing was
///   signed.
/// - `ErrorEarlierOperationExecuted` (102): an earlier withdrawal from this
///   account turns out to have executed. Nothing was signed; calling again
///   withdraws again.
/// - `ErrorPendingOperationStore` (103): the operation could not be recorded,
///   so nothing was sent.
/// - `ErrorUnknown` (99), classed as not sent and not retryable, with a
///   message that says to check the balance: an earlier withdrawal from this
///   account was closed by this call with nothing to show whether it
///   executed. Nothing was signed. The refusal is made once; calling again
///   withdraws.
///
/// An error whose delivery class is "maybe sent" usually leaves the operation
/// open, a node's own refusal included: the host must not withdraw again on
/// its own, and a second call is refused with 101 until the first is
/// resolved. The class does not say whether the record is open; the
/// pending-operations list does.
///
/// On success `out_changeset` is empty when the result of the withdrawal
/// brought no balances and a proved block that holds its own transition
/// showed that it executed (`proved_by_later_read` in the evidence of the
/// `_with_wait_result` form: nothing else shows this write executed).
/// The wallet's own balances are then right, or become so with the next sync.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_withdraw(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    output_script: *const u8,
    output_script_len: usize,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            withdraw_to_script(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
                output_script,
                output_script_len,
                core_fee_per_byte,
                fee_strategy,
                fee_strategy_count,
                signer_address_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_withdraw`]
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
pub unsafe extern "C" fn platform_address_wallet_withdraw_with_wait_result(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    output_script: *const u8,
    output_script_len: usize,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            withdraw_to_script(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
                output_script,
                output_script_len,
                core_fee_per_byte,
                fee_strategy,
                fee_strategy_count,
                signer_address_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_address_wallet_withdraw`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn withdraw_to_script(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    output_script: *const u8,
    output_script_len: usize,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_changeset);
    // Sentinel first: input parsing, the wallet lookup, and the async
    // withdraw below are all fallible. See
    // `PlatformAddressChangeSetFFI::empty` for the double-free rationale.
    *out_changeset = PlatformAddressChangeSetFFI::empty();
    check_ptr!(output_script);
    check_ptr!(signer_address_handle);

    let script_bytes = std::slice::from_raw_parts(output_script, output_script_len);
    let core_script = CoreScript::from_bytes(script_bytes.to_vec());

    let input_selection = unwrap_result_or_return!(parse_input_selection(
        input_type,
        explicit_inputs,
        explicit_inputs_count,
        nonce_inputs,
        nonce_inputs_count,
    ));

    let fee = parse_fee_strategy(fee_strategy, fee_strategy_count);

    // Clone the wallet out of handle storage so the read lock is released
    // before the long-running withdraw, then poll on a worker thread
    // (8 MB stack): the withdraw future verifies the execution proof, and
    // GroveDB proof verification recurses past the ~512 KB stacks of iOS
    // dispatch / Swift-concurrency threads (see runtime.rs) — polling it
    // on the calling thread crashes with EXC_BAD_ACCESS after the funds
    // already moved on-chain. Round-trip the signer pointer through
    // `usize` so the future's capture is `Send + 'static`; the caller
    // guarantees the handle outlives this synchronously-awaited call.
    let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.clone());
    let wallet = unwrap_option_or_return!(option);
    let signer_addr = signer_address_handle as usize;
    let result = block_on_worker(async move {
        let address_signer: &VTableSigner = unsafe { &*(signer_addr as *const VTableSigner) };
        wallet
            .withdraw(
                account_index,
                input_selection,
                core_script,
                core_fee_per_byte,
                fee,
                None,
                address_signer,
            )
            .await
    });
    let changeset = keep(evidence, unwrap_result_or_return!(result));
    *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
    PlatformWalletFFIResult::ok()
}

/// Withdraw platform credits to a Core L1 address given as a base58
/// string (e.g. `yXV…` on testnet / `X…` on mainnet).
///
/// Sibling of [`platform_address_wallet_withdraw`] that accepts a
/// human-facing Core address instead of a pre-built `output_script`
/// byte buffer. The address is parsed and **network-checked against
/// the wallet's own network** entirely on the Rust side — a
/// testnet-shaped address can never be withdrawn to on a mainnet
/// wallet (and vice versa). The resulting P2PKH/P2SH `script_pubkey`
/// is then handed to the same `wallet.withdraw(...)` entry point, so
/// input selection, fee strategy, signing and the refusals for an earlier
/// operation are identical to the raw-script path.
///
/// `signer_address_handle` is a `*mut SignerHandle` produced by
/// `dash_sdk_signer_create_with_ctx` (e.g. via `KeychainSigner.handle`)
/// and is consumed as `Signer<PlatformAddress>` for each input
/// address. The caller retains ownership of the handle; this function
/// does NOT destroy it.
///
/// Free result with `platform_address_wallet_free_changeset`.
///
/// # Safety
/// - `core_address` must be a valid, non-null, NUL-terminated C string.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` that outlives this call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_withdraw_to_address(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            withdraw_to_address(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
                core_address,
                core_fee_per_byte,
                fee_strategy,
                fee_strategy_count,
                signer_address_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_withdraw_to_address`]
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
pub unsafe extern "C" fn platform_address_wallet_withdraw_to_address_with_wait_result(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            withdraw_to_address(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
                core_address,
                core_fee_per_byte,
                fee_strategy,
                fee_strategy_count,
                signer_address_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_address_wallet_withdraw_to_address`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn withdraw_to_address(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_changeset);
    // Sentinel first — address parsing, the `ErrorInvalidNetwork` path, and
    // the async withdraw are all reachable from a caller-controlled address
    // string, so publish the empty changeset before them (and before the
    // `core_address` / signer null checks below) to keep every early return
    // FFI-safe. See `PlatformAddressChangeSetFFI::empty` for the double-free
    // rationale.
    *out_changeset = PlatformAddressChangeSetFFI::empty();
    check_ptr!(core_address);
    check_ptr!(signer_address_handle);

    let address_str = unwrap_result_or_return!(std::ffi::CStr::from_ptr(core_address).to_str());
    // Parse the address as network-unchecked first; the network is
    // pulled from the wallet (not threaded as a parameter, which would
    // be ambiguous if the two disagreed) and enforced below.
    let unchecked_address = unwrap_result_or_return!(dashcore::Address::from_str(address_str));

    let input_selection = unwrap_result_or_return!(parse_input_selection(
        input_type,
        explicit_inputs,
        explicit_inputs_count,
        nonce_inputs,
        nonce_inputs_count,
    ));

    let fee = parse_fee_strategy(fee_strategy, fee_strategy_count);

    withdraw_to_checked_address(
        handle,
        account_index,
        input_selection,
        unchecked_address,
        core_fee_per_byte,
        fee,
        signer_address_handle,
        None,
        None,
        out_changeset,
        evidence,
    )
}

/// Withdraw exactly `amount` credits from a platform-payment account to a
/// Core L1 address, with the wallet choosing the input addresses.
///
/// `amount` is what leaves Platform. The wallet takes the account's addresses
/// largest first until they cover the amount and the transition fee, and pays
/// the fee from what stays on the largest one
/// (`InputSelection::AutoForAmount`). An amount the account cannot meet is
/// refused with `ErrorWithdrawalAmountOutOfRange` before anything is signed;
/// [`platform_address_wallet_preflight_withdrawal_amount`] reports the range
/// that would work.
///
/// It is a pending operation of the wallet, and answers for it, as
/// [`platform_address_wallet_withdraw`] does.
///
/// The address is parsed and network-checked as in
/// [`platform_address_wallet_withdraw_to_address`], and the result is freed
/// the same way, with `platform_address_wallet_free_changeset`.
///
/// # Safety
/// - `core_address` must be a valid, non-null, NUL-terminated C string.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` that outlives this call.
/// - `out_changeset` must be a valid, non-null, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_withdraw_amount_to_address(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            withdraw_amount_to_address(
                handle,
                account_index,
                amount,
                core_address,
                core_fee_per_byte,
                signer_address_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_withdraw_amount_to_address`]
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
pub unsafe extern "C" fn platform_address_wallet_withdraw_amount_to_address_with_wait_result(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            withdraw_amount_to_address(
                handle,
                account_index,
                amount,
                core_address,
                core_fee_per_byte,
                signer_address_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_address_wallet_withdraw_amount_to_address`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn withdraw_amount_to_address(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_changeset);
    // Sentinel first, as in `platform_address_wallet_withdraw_to_address`.
    *out_changeset = PlatformAddressChangeSetFFI::empty();
    check_ptr!(core_address);
    check_ptr!(signer_address_handle);

    let address_str = unwrap_result_or_return!(std::ffi::CStr::from_ptr(core_address).to_str());
    let unchecked_address = unwrap_result_or_return!(dashcore::Address::from_str(address_str));

    withdraw_to_checked_address(
        handle,
        account_index,
        InputSelection::AutoForAmount(amount),
        unchecked_address,
        core_fee_per_byte,
        // The planner owns the fee strategy for a wallet-chosen input set.
        parse_fee_strategy(std::ptr::null(), 0),
        signer_address_handle,
        None,
        None,
        out_changeset,
        evidence,
    )
}

/// Withdraw platform credits to a Core L1 address, spending from the wallet's
/// own P2PQKH addresses as well as its P2PKH ones.
///
/// [`platform_address_wallet_withdraw_to_address`] with typed inputs, signing
/// for both kinds: `signer_address_handle` signs for P2PKH addresses as
/// there, and the P2PQKH addresses the wallet holds are signed for in Rust,
/// with keys derived from the wallet's seed, which is read through
/// `mnemonic_resolver_handle` for this call and wiped after it.
///
/// `input_type` says where the credits come from:
/// - `Auto`: everything the account can withdraw, from its addresses of both
///   kinds. [`platform_address_wallet_preflight_withdrawal_with_p2pqkh`]
///   reports what that is. The wallet chooses the address that pays the fee;
///   `fee_strategy` is not read. While the network is below protocol version
///   16, which has no P2PQKH addresses, only the P2PKH ones are withdrawn from.
/// - `Explicit`: from the `explicit_inputs_count` addresses in
///   `explicit_inputs`, taking `credits` from each; the nonces are fetched.
///   A fee-strategy index refers to the inputs in canonical address order, in
///   which P2PKH addresses sort before P2PQKH ones. Without a fee strategy
///   input 0 in that order pays, and must hold the fee on top of the credits
///   taken from it.
/// - `ExplicitWithNonces` is refused with `ErrorInvalidParameter`.
///
/// The mnemonic is read only when the withdrawal may spend from a P2PQKH
/// address the wallet holds: one is named in `explicit_inputs`, or under
/// `Auto` the account has any and the network has the address type.
///
/// On success `out_changeset` lists the wallet's P2PKH addresses the
/// withdrawal changed, and is empty when it changed none. It never lists a
/// P2PQKH address, which does not fit its rows: read the new balances of
/// those with `platform_address_wallet_p2pqkh_addresses`. The wallet has
/// recorded them by then, unless the node asked for them was behind the block
/// that holds the withdrawal: they are recorded later, and the pending
/// operation stays open until they are.
///
/// The withdrawal is a pending operation of the wallet, and answers for it, as
/// [`platform_address_wallet_withdraw`] does.
///
/// What is refused with nothing sent, and with which code, is as on
/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`](super::platform_address_wallet_transfer_typed_with_mnemonic_resolver):
/// among others `ErrorProtocolVersionNotActive` (70) and
/// `ErrorSdkPinnedBelowProtocolVersion` (75) for a named P2PQKH input where
/// the address type is missing. A Core address of another network is refused
/// with `ErrorInvalidNetwork` before the mnemonic is read.
///
/// Both input handles stay the caller's: this function destroys neither.
/// Free `out_changeset` with `platform_address_wallet_free_changeset` and
/// the returned result with `platform_wallet_ffi_result_free`.
///
/// # Safety
/// - `explicit_inputs` must point to `explicit_inputs_count` valid
///   [`PlatformAddressDestinationCreditFFI`] values (or be null when the
///   count is 0), each address's bytes readable for its length for the
///   duration of the call.
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and stay valid for the duration of
///   the call.
/// - `core_address`, the fee strategy, the signer and `out_changeset` follow
///   [`platform_address_wallet_withdraw_to_address`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_withdraw_to_address_with_mnemonic_resolver(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            withdraw_to_address_with_resolver(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                core_address,
                core_fee_per_byte,
                fee_strategy,
                fee_strategy_count,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`]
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
pub unsafe extern "C" fn platform_address_wallet_withdraw_to_address_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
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
            withdraw_to_address_with_resolver(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                core_address,
                core_fee_per_byte,
                fee_strategy,
                fee_strategy_count,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn withdraw_to_address_with_resolver(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_changeset);
    *out_changeset = PlatformAddressChangeSetFFI::empty();

    let decode_inputs = || match input_type {
        InputSelectionType::Auto => Ok(InputSelection::Auto),
        InputSelectionType::Explicit => {
            parse_typed_explicit_inputs(explicit_inputs, explicit_inputs_count)
                .map(InputSelection::Explicit)
                .map_err(PlatformWalletFFIResult::from)
        }
        InputSelectionType::ExplicitWithNonces => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "this withdrawal fetches the nonces of its inputs: use Explicit or Auto",
        )),
    };

    withdraw_with_mnemonic_resolver(
        handle,
        account_index,
        decode_inputs,
        core_address,
        core_fee_per_byte,
        fee_strategy,
        fee_strategy_count,
        signer_address_handle,
        mnemonic_resolver_handle,
        None,
        out_changeset,
        evidence,
    )
}

/// Withdraw exactly `amount` credits to a Core L1 address, with the wallet
/// choosing among the account's P2PQKH addresses as well as its P2PKH ones.
///
/// [`platform_address_wallet_withdraw_amount_to_address`] over the addresses
/// of both kinds, signed for, and refused, as on
/// [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`]
/// with `Auto`.
/// [`platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh`]
/// reports the fee and the range that would work.
///
/// # Safety
/// As [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        WITHDRAWAL_OPERATION,
        WritePanic::maybe_sent(WITHDRAWAL_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            withdraw_amount_to_address_with_resolver(
                handle,
                account_index,
                amount,
                core_address,
                core_fee_per_byte,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver`]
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
pub unsafe extern "C" fn platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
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
            withdraw_amount_to_address_with_resolver(
                handle,
                account_index,
                amount,
                core_address,
                core_fee_per_byte,
                signer_address_handle,
                mnemonic_resolver_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn withdraw_amount_to_address_with_resolver(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_address: *const c_char,
    core_fee_per_byte: u32,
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
        None,
        out_changeset,
        evidence,
    )
}

/// What the withdrawal exports are called in a refusal and in the report of a
/// panic: one name, for the guard at each export and for the bodies they share.
pub(crate) const WITHDRAWAL_OPERATION: &str = "platform address withdrawal";

/// What a host does after a withdrawal panicked: the panic may have come
/// after the broadcast.
pub(super) const WITHDRAWAL_PANIC_GUIDANCE: &str =
    "The withdrawal may have been sent. Do not retry it: \
     sync the platform addresses and check their balances first.";

/// The part the withdrawals through a mnemonic resolver share, run inside the panic
/// guard of the export that calls it. `out_changeset`
/// holds the empty sentinel already; `decode_inputs` marshals the export's
/// inputs into what the wallet takes.
///
/// # Safety
/// As [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`].
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn withdraw_with_mnemonic_resolver(
    handle: Handle,
    account_index: u32,
    decode_inputs: impl FnOnce() -> Result<InputSelection, PlatformWalletFFIResult>,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    max_fee_credits: Option<Credits>,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(core_address);
    check_ptr!(signer_address_handle);
    check_ptr!(mnemonic_resolver_handle);

    let input_selection = unwrap_result_or_return!(decode_inputs());
    let address_str = unwrap_result_or_return!(std::ffi::CStr::from_ptr(core_address).to_str());
    let unchecked_address = unwrap_result_or_return!(dashcore::Address::from_str(address_str));
    withdraw_to_checked_address(
        handle,
        account_index,
        input_selection,
        unchecked_address,
        core_fee_per_byte,
        parse_fee_strategy(fee_strategy, fee_strategy_count),
        signer_address_handle,
        Some(mnemonic_resolver_handle),
        max_fee_credits,
        out_changeset,
        evidence,
    )
}

/// The part every withdrawal to a Core address shares: check the address
/// against the wallet's network, run the withdrawal, keep the evidence of its
/// wait in `evidence`, write the changeset. With
/// a `mnemonic_resolver_handle` the withdrawal also signs for the `P2pqkh`
/// addresses the wallet holds.
///
/// # Safety
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` that outlives this call, and so must a
///   `mnemonic_resolver_handle` be.
/// - `out_changeset` must be a valid, writable pointer.
#[allow(clippy::too_many_arguments)]
unsafe fn withdraw_to_checked_address(
    handle: Handle,
    account_index: u32,
    input_selection: InputSelection,
    unchecked_address: dashcore::Address<NetworkUnchecked>,
    core_fee_per_byte: u32,
    fee: AddressFundsFeeStrategy,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: Option<*mut MnemonicResolverHandle>,
    max_fee_credits: Option<Credits>,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    if let Err(result) = ensure_not_on_runtime(WITHDRAWAL_OPERATION) {
        return result;
    }

    // Clone the wallet out of handle storage so the read lock is released
    // before the network check + long-running withdraw.
    let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.clone());
    let wallet = unwrap_option_or_return!(option);

    // Network check: reject an address that doesn't belong to the
    // wallet's network before any signing or submission happens.
    // Mirrors the `require_network` precedent used elsewhere in the
    // FFI for Core-address handling. `require_network` consumes the
    // unchecked address, which isn't reused afterwards. Surfaced as the
    // dedicated `ErrorInvalidNetwork` code instead of flattening to
    // `ErrorUnknown` via the blanket `From<PlatformWalletError>` impl.
    let checked_address = match unchecked_address.require_network(wallet.network()) {
        Ok(a) => a,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidNetwork,
                format!(
                    "Core address is not valid for the wallet's network ({:?}): {e}",
                    wallet.network()
                ),
            );
        }
    };
    let core_script = CoreScript::new(checked_address.script_pubkey());

    // The first step, before the seed question and the host's keychain are waited for: another
    // withdrawal that is sent and settled meanwhile counts as an earlier one.
    let begun = unwrap_result_or_return!(wallet.begin_withdrawal(
        account_index,
        input_selection,
        core_script,
        core_fee_per_byte,
        fee,
        max_fee_credits,
    ));

    let (begun, seed) = match mnemonic_resolver_handle {
        None => (begun, None),
        Some(resolver) => {
            // Before the seed is read: a withdrawal that needs none, or is
            // refused, leaves the host's keychain alone.
            let (needed, begun) =
                block_on_worker(async move { (begun.needs_p2pqkh_seed().await, begun) });
            let seed = if unwrap_result_or_return!(needed) {
                Some(unwrap_result_or_return!(resolve_seed_from_resolver(
                    resolver,
                    &wallet.wallet_id()
                )))
            } else {
                None
            };
            (begun, seed)
        }
    };

    // Poll on a worker thread (8 MB stack): the withdraw future verifies
    // the execution proof, and GroveDB proof verification recurses past
    // the ~512 KB stacks of iOS dispatch / Swift-concurrency threads (see
    // runtime.rs) — polling it on the calling thread crashes with
    // EXC_BAD_ACCESS after the funds already moved on-chain. Round-trip
    // the signer pointer through `usize` so the future's capture is
    // `Send + 'static`; the caller guarantees the handle outlives this
    // synchronously-awaited call.
    let signer_addr = signer_address_handle as usize;
    let result = block_on_worker(async move {
        let address_signer: &VTableSigner = unsafe { &*(signer_addr as *const VTableSigner) };
        begun.send_with_p2pqkh_seed(seed, address_signer).await
    });
    let changeset = keep(evidence, unwrap_result_or_return!(result));
    *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
    PlatformWalletFFIResult::ok()
}

/// How `platform_address_wallet_preflight_withdrawal` should present a
/// `PlatformWalletError` returned by the planner.
///
/// Extracted from the FFI entry point so the exact error→outcome mapping is
/// unit-testable without a wallet handle or a mock SDK.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PreflightOutcome {
    /// Not an FFI error: write `can_withdraw = false` (zeroed figures) and
    /// return a Success-coded result whose message is the error's `Display`.
    /// Covers both the permanent "can't fund" states and transient, RETRYABLE
    /// "can't confirm right now" failures.
    DisabledWithReason,
    /// A genuine fault: leave `out` untouched and return the mapped FFI error
    /// code (via the blanket `From<PlatformWalletError>`), so callers can
    /// surface/monitor it through `throwIfError()`.
    Structural,
}

/// The FFI outcome of a planner error. The wallet decides whether it is an answer about the
/// spend or a failure ([`PlatformWalletError::is_address_preflight_answer`]).
pub(super) fn classify_preflight_error(err: &PlatformWalletError) -> PreflightOutcome {
    if err.is_address_preflight_answer() {
        PreflightOutcome::DisabledWithReason
    } else {
        PreflightOutcome::Structural
    }
}

/// Preflight an AUTO withdrawal of a platform-payment account WITHOUT signing,
/// broadcasting, or consuming a Core receive address.
///
/// Runs the same Rust planning phase the real withdraw path executes
/// (`PlatformAddressWallet::preflight_withdrawal` →
/// `plan_withdrawal`/`reserve_withdrawal_fee_on_largest_input`): it reads the
/// account's authoritative on-chain balances (one `AddressInfo::fetch_many`
/// proof query — the same query the spend makes again, plans from, and signs
/// with no further read), drops
/// sub-`min_input_amount` dust, estimates the transition fee from the selected
/// input count (NOT from any destination script — no Core address is needed or
/// touched), reserves that fee on the largest-balance input, and verifies the
/// net clears `system_limits.min_withdrawal_amount`. Because the plan is sized
/// from on-chain balances rather than the wallet cache, gating a UI submit
/// button on the result keeps it in lockstep with what the spend path accepts
/// even when the cached balance is stale or doubled.
///
/// On success `out` is written with `can_withdraw = true` and the net /
/// estimated-fee figures, and the call returns [`PlatformWalletFFIResult::ok`].
///
/// A genuine **"can't fund"** outcome — the account is all dust
/// (`OnlyDustInputs`), the largest input can't keep the per-input minimum after
/// the fee, the net falls below the minimum withdrawal amount, more funded
/// addresses than the protocol's `max_address_inputs` clear the minimum, the
/// net exceeds `max_withdrawal_amount`, or there are no funded addresses
/// (`AddressOperation`) — is NOT an FFI error: `out` is written with
/// `can_withdraw = false` (and zeroed figures) and the call still returns a
/// **Success-coded** [`PlatformWalletFFIResult`] whose `message` carries the
/// planner's typed `Display` reason (so a caller that wants a human-readable
/// explanation can read it without mirroring protocol constants in Swift). The
/// authoritative signal is `can_withdraw`; the message is advisory.
///
/// A **transient, RETRYABLE** network / proof-verification failure — the
/// planner's `AddressInfo::fetch_many` balance query couldn't reach a node or
/// its proof failed to verify — is ALSO reported as `can_withdraw = false` with
/// a Success code and the SDK error's message, NOT as a structural FFI error.
/// "Retryable" is decided authoritatively by
/// [`dash_sdk::Error::can_retry()`](dash_sdk::dapi_client::CanRetry::can_retry)
/// (true for stale-node, timeout, and proof-verification errors), so only SDK
/// errors that a retry could actually clear take this arm. Rationale: from the
/// UI's perspective a retryable failure is "can't confirm you can withdraw
/// right now" (retry when connectivity returns), not "this handle/account is
/// broken." Surfacing it as a normal disabled-with-reason result lets the
/// caller show a retryable explanation instead of a silent structural throw
/// indistinguishable from a bad handle.
///
/// A **structural** failure is reported as an FFI error code with `out` left
/// untouched: a bad/destroyed handle, a missing account at `account_index`
/// (`WalletNotFound` / `AddressSync`), OR a NON-retryable SDK error —
/// misconfiguration, an invariant violation, a protocol/consensus error, etc.
/// (`PlatformWalletError::Sdk(e)` where `!e.can_retry()`). Those are genuine
/// faults a caller should surface/monitor via `throwIfError()`, not silently
/// present as a retryable "can't fund."
///
/// # Safety
/// - `out` must be a valid, non-null, writable `*mut WithdrawalPreflightFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_preflight_withdrawal(
    handle: Handle,
    account_index: u32,
    core_fee_per_byte: u32,
    out: *mut WithdrawalPreflightFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out);

    // Clone the wallet out of handle storage so the read lock is released
    // before the fetch, then poll on a worker thread (8 MB stack). The
    // preflight now issues an `AddressInfo::fetch_many` proof query to read
    // authoritative on-chain balances (so the gate can't approve what the
    // spend rejects), and GroveDB proof verification recurses past the
    // ~512 KB stacks of iOS dispatch / Swift-concurrency threads (see
    // runtime.rs) — polling it on the calling thread would crash with
    // EXC_BAD_ACCESS, the same reason the withdraw path uses the worker.
    let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.clone());
    let wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        wallet
            .preflight_withdrawal(account_index, core_fee_per_byte)
            .await
    });

    write_withdrawal_preflight(result, out)
}

/// Preflight the withdrawal of everything
/// [`platform_address_wallet_withdraw_to_address_with_mnemonic_resolver`]
/// makes with `Auto`: [`platform_address_wallet_preflight_withdrawal`] with
/// the account's P2PQKH addresses counted beside its P2PKH ones, and the fee
/// of the inputs of both kinds.
///
/// No mnemonic is read: the wallet knows which P2PQKH addresses its seed signs
/// for. `signer_address_handle` is the signer the withdrawal will be given. It
/// is asked which P2PKH addresses it can sign for, since the withdrawal leaves
/// the others out when the account has P2PQKH addresses, and signs nothing.
///
/// While the network is below protocol version 16 no P2PQKH address is
/// counted, as none is withdrawn from. More P2PQKH inputs than one transition
/// has room for (their witnesses are kilobytes each) are a "can't fund"
/// outcome with the reason; withdraw an amount then.
///
/// Outcomes follow [`platform_address_wallet_preflight_withdrawal_amount`],
/// the refusal from inside a wallet callback included.
///
/// # Safety
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` that outlives this call.
/// - `out` must be a valid, non-null, writable `*mut WithdrawalPreflightFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_preflight_withdrawal_with_p2pqkh(
    handle: Handle,
    account_index: u32,
    core_fee_per_byte: u32,
    signer_address_handle: *mut SignerHandle,
    out: *mut WithdrawalPreflightFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out);
    preflight_with_p2pqkh(
        handle,
        account_index,
        None,
        core_fee_per_byte,
        signer_address_handle,
        |result| write_withdrawal_preflight(result, out),
    )
}

/// Preflight the withdrawal of exactly `amount` credits
/// [`platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver`]
/// makes: [`platform_address_wallet_preflight_withdrawal_amount`] with the
/// account's P2PQKH addresses counted, as on
/// [`platform_address_wallet_preflight_withdrawal_with_p2pqkh`].
///
/// # Safety
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` that outlives this call.
/// - `out` must be a valid, non-null, writable
///   `*mut WithdrawalAmountPreflightFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_fee_per_byte: u32,
    signer_address_handle: *mut SignerHandle,
    out: *mut WithdrawalAmountPreflightFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out);
    preflight_with_p2pqkh(
        handle,
        account_index,
        Some(amount),
        core_fee_per_byte,
        signer_address_handle,
        |result| write_withdrawal_amount_preflight(result, out),
    )
}

/// Body of the preflights that count P2PQKH addresses: plans the withdrawal of
/// everything, or of `amount`, and hands the planner's answer to `write`. A
/// call that could not be made, a panic included, is an error and writes
/// nothing.
///
/// # Safety
/// `signer_address_handle` must be null or a valid, non-destroyed
/// `*mut SignerHandle` that outlives this call.
unsafe fn preflight_with_p2pqkh(
    handle: Handle,
    account_index: u32,
    amount: Option<u64>,
    core_fee_per_byte: u32,
    signer_address_handle: *mut SignerHandle,
    write: impl FnOnce(Result<WithdrawalPlan, PlatformWalletError>) -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_address_handle);

    // As for the withdrawal: `block_on_worker` re-raises a worker's panic here.
    catch_panic_to_code(
        "platform address withdrawal preflight",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was signed or sent; the preflight can be retried.",
        || {
            if let Err(result) = ensure_not_on_runtime("withdrawal preflight") {
                return result;
            }
            let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.clone());
            let wallet = unwrap_option_or_return!(option);
            // Worker thread for the same reason as the preflight above: the
            // balance read verifies a GroveDB proof.
            let signer_addr = signer_address_handle as usize;
            write(block_on_worker(async move {
                let address_signer: &VTableSigner =
                    unsafe { &*(signer_addr as *const VTableSigner) };
                wallet
                    .preflight_withdrawal_with_held_p2pqkh(
                        account_index,
                        amount,
                        core_fee_per_byte,
                        address_signer,
                    )
                    .await
            }))
        },
    )
}

/// Writes the planner's answer for a withdrawal of everything into `out`.
///
/// # Safety
/// `out` must be valid and writable.
unsafe fn write_withdrawal_preflight(
    result: Result<WithdrawalPlan, PlatformWalletError>,
    out: *mut WithdrawalPreflightFFI,
) -> PlatformWalletFFIResult {
    match result {
        Ok(plan) => {
            *out = WithdrawalPreflightFFI {
                can_withdraw: true,
                net_withdrawable: plan.net_withdrawable,
                estimated_fee: plan.estimated_fee,
            };
            PlatformWalletFFIResult::ok()
        }
        // Route the error through the shared classifier so the retryability
        // policy lives in one unit-testable place (`classify_preflight_error`).
        Err(err) => match classify_preflight_error(&err) {
            // "Can't fund" (permanent) and "can't confirm right now" (transient
            // but RETRYABLE) both present as a NORMAL result, not an FFI error:
            // `can_withdraw = false` with zeroed figures so the UI can disable
            // submit and explain why. Carry the typed reason as a Success-coded
            // message so callers that want a human-readable explanation can read
            // it; the `can_withdraw` flag is the authoritative signal and the
            // Success code keeps this off the error path (`.check()` on the Swift
            // side only inspects the code).
            PreflightOutcome::DisabledWithReason => {
                *out = WithdrawalPreflightFFI {
                    can_withdraw: false,
                    net_withdrawable: 0,
                    estimated_fee: 0,
                };
                PlatformWalletFFIResult::success_with_message(err.to_string())
            }
            // Structural failures (bad handle / missing wallet / missing account,
            // and NON-retryable SDK errors) stay FFI errors with `out` untouched,
            // mapped via the blanket `From<PlatformWalletError>`.
            PreflightOutcome::Structural => err.into(),
        },
    }
}

/// Preflight a withdrawal of exactly `amount` credits from a platform-payment
/// account, without signing, broadcasting or consuming a Core receive address.
///
/// Runs the planner the withdrawal itself runs
/// (`PlatformAddressWallet::preflight_withdrawal_amount`), on the
/// account's on-chain balances, so what this reports is what
/// [`platform_address_wallet_withdraw_amount_to_address`] will do.
///
/// Outcomes follow [`platform_address_wallet_preflight_withdrawal`]:
/// - The amount can be withdrawn: `out` has `can_withdraw = true`, the fee,
///   the number of addresses drawn from and the range, and the call returns
///   [`PlatformWalletFFIResult::ok`].
/// - The amount is outside the range, the account cannot fund any withdrawal,
///   or a retryable network failure kept the balances from being read: `out`
///   has `can_withdraw = false` and the call returns a **Success-coded**
///   result whose `message` is the reason. For an amount outside the range,
///   `min_withdrawable` and `max_withdrawable` are filled in.
/// - Called from inside a wallet callback (a thread already on this crate's
///   runtime): refused with `ErrorWalletOperation` and `out` untouched, as is
///   [`platform_address_wallet_withdraw_amount_to_address`]. Call from
///   another thread.
/// - A structural failure (bad handle, missing account, non-retryable SDK
///   error) is an FFI error and leaves `out` untouched.
///
/// # Safety
/// - `out` must be a valid, non-null, writable
///   `*mut WithdrawalAmountPreflightFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_preflight_withdrawal_amount(
    handle: Handle,
    account_index: u32,
    amount: u64,
    core_fee_per_byte: u32,
    out: *mut WithdrawalAmountPreflightFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out);
    if let Err(result) = ensure_not_on_runtime("withdrawal amount preflight") {
        return result;
    }

    // Worker thread for the same reason as the preflight above: the balance
    // read verifies a GroveDB proof.
    let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.clone());
    let wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        wallet
            .preflight_withdrawal_amount(account_index, amount, core_fee_per_byte)
            .await
    });

    write_withdrawal_amount_preflight(result, out)
}

/// Writes the planner's answer for a requested amount into `out`.
///
/// # Safety
/// `out` must be valid and writable.
unsafe fn write_withdrawal_amount_preflight(
    result: Result<WithdrawalPlan, PlatformWalletError>,
    out: *mut WithdrawalAmountPreflightFFI,
) -> PlatformWalletFFIResult {
    match withdrawal_amount_preflight(result) {
        Ok((preflight, reason)) => {
            *out = preflight;
            match reason {
                None => PlatformWalletFFIResult::ok(),
                Some(reason) => PlatformWalletFFIResult::success_with_message(reason),
            }
        }
        Err(err) => err.into(),
    }
}

/// Turn the planner's answer for a requested amount into what the preflight
/// writes: the figures and, when the amount cannot be withdrawn, the reason.
/// `Err` is a structural failure the entry point returns as an FFI error.
fn withdrawal_amount_preflight(
    result: Result<WithdrawalPlan, PlatformWalletError>,
) -> Result<(WithdrawalAmountPreflightFFI, Option<String>), PlatformWalletError> {
    let cannot_withdraw = |min_withdrawable, max_withdrawable| WithdrawalAmountPreflightFFI {
        can_withdraw: false,
        amount: 0,
        estimated_fee: 0,
        input_count: 0,
        min_withdrawable,
        max_withdrawable,
    };
    match result {
        Ok(plan) => Ok((
            WithdrawalAmountPreflightFFI {
                can_withdraw: true,
                amount: plan.net_withdrawable,
                estimated_fee: plan.estimated_fee,
                input_count: u32::try_from(plan.inputs.len()).unwrap_or(u32::MAX),
                min_withdrawable: plan.min_withdrawable,
                max_withdrawable: plan.max_withdrawable,
            },
            None,
        )),
        Err(err) => match classify_preflight_error(&err) {
            PreflightOutcome::DisabledWithReason => {
                let reason = err.to_string();
                let preflight = match err {
                    PlatformWalletError::WithdrawalAmountOutOfRange { min, max, .. } => {
                        cannot_withdraw(min, max)
                    }
                    _ => cannot_withdraw(0, 0),
                };
                Ok((preflight, Some(reason)))
            }
            PreflightOutcome::Structural => Err(err),
        },
    }
}

#[cfg(test)]
mod p2pqkh_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::dapi_client::CanRetry;
    use dashcore::Network;

    /// Pins the exact network-validation mechanism
    /// `platform_address_wallet_withdraw_to_address` relies on: a
    /// testnet-prefixed Core address must pass `require_network` on a
    /// testnet wallet and fail on a mainnet wallet, and the resulting
    /// script must be a P2PKH that builds a `CoreScript`.
    ///
    /// We exercise the helper logic directly (parse → require_network →
    /// script_pubkey → CoreScript) rather than the FFI entry point,
    /// which would need a live wallet handle.
    #[test]
    fn withdraw_address_network_check_rejects_wrong_network() {
        // A valid testnet-prefixed (0x8C, "y…") P2PKH address.
        let addr = "yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA";
        let unchecked = dashcore::Address::from_str(addr).expect("valid base58 address");

        // Mainnet wallet must reject a testnet address.
        assert!(
            unchecked.clone().require_network(Network::Mainnet).is_err(),
            "testnet address must fail require_network(Mainnet)"
        );

        // Testnet wallet must accept it, and the script must be P2PKH.
        let checked = unchecked
            .require_network(Network::Testnet)
            .expect("testnet address must pass require_network(Testnet)");
        let script = checked.script_pubkey();
        let core_script = CoreScript::new(script);
        assert!(
            core_script.is_p2pkh(),
            "a P2PKH address must produce a P2PKH CoreScript"
        );
    }

    // ---- Preflight error classification -------------------------------------
    //
    // Pin the exact `PlatformWalletError` → outcome mapping the preflight FFI
    // relies on, so the retryability policy can't silently regress. The
    // classifier is the load-bearing part: a NON-retryable SDK error
    // (misconfig / invariant / consensus) must stay STRUCTURAL — presenting it
    // as a Success-coded retryable "can't fund" would hide a genuine fault from
    // `throwIfError()` monitoring. Retryable SDK errors and the planner's typed
    // can't-fund states must be disabled-with-reason.

    /// A RETRYABLE SDK error (per `dash_sdk::Error::can_retry()` — here a
    /// timeout) must be `DisabledWithReason`: the balance query can be retried,
    /// so the UI shows "can't confirm right now," not a structural throw.
    #[test]
    fn retryable_sdk_error_is_disabled_with_reason() {
        let err = PlatformWalletError::Sdk(dash_sdk::Error::TimeoutReached(
            std::time::Duration::from_secs(1),
            "balance query timed out".to_string(),
        ));
        // Guard the premise: this variant really is retryable.
        assert!(
            matches!(&err, PlatformWalletError::Sdk(e) if e.can_retry()),
            "test premise: TimeoutReached must be retryable"
        );
        assert_eq!(
            classify_preflight_error(&err),
            PreflightOutcome::DisabledWithReason
        );
    }

    /// A transfer preflight of an account whose only funded addresses are the
    /// destinations cannot fund the transfer: an answer with a reason.
    #[test]
    fn only_output_addresses_funded_is_disabled_with_reason() {
        let err = PlatformWalletError::OnlyOutputAddressesFunded {
            funded_outputs: vec![],
            sub_min_count: 0,
            sub_min_aggregate: 0,
            min_input_amount: 0,
        };
        assert_eq!(
            classify_preflight_error(&err),
            PreflightOutcome::DisabledWithReason
        );
    }

    /// A NON-retryable SDK error (here a misconfiguration) must be
    /// `Structural`: a retry can't clear it, so it stays a real FFI error that
    /// `throwIfError()` surfaces — NOT a Success-coded retryable "can't fund".
    /// This is the exact over-broad-catch-all case the second review flagged.
    #[test]
    fn non_retryable_sdk_error_is_structural() {
        let err =
            PlatformWalletError::Sdk(dash_sdk::Error::Config("bad SDK configuration".to_string()));
        // Guard the premise: this variant is NOT retryable.
        assert!(
            matches!(&err, PlatformWalletError::Sdk(e) if !e.can_retry()),
            "test premise: Config must NOT be retryable"
        );
        assert_eq!(classify_preflight_error(&err), PreflightOutcome::Structural);
    }

    /// A missing wallet handle / account is structural.
    #[test]
    fn wallet_not_found_is_structural() {
        let err = PlatformWalletError::WalletNotFound("0xdeadbeef".to_string());
        assert_eq!(classify_preflight_error(&err), PreflightOutcome::Structural);
    }

    /// The planner's typed can't-fund states are disabled-with-reason (the UI
    /// shows the reason and keeps submit disabled — no throw).
    #[test]
    fn cant_fund_states_are_disabled_with_reason() {
        let dust = PlatformWalletError::OnlyDustInputs {
            sub_min_count: 3,
            sub_min_aggregate: 500,
            min_input_amount: 100_000,
        };
        assert_eq!(
            classify_preflight_error(&dust),
            PreflightOutcome::DisabledWithReason
        );

        let op = PlatformWalletError::AddressOperation("net below minimum withdrawal".to_string());
        assert_eq!(
            classify_preflight_error(&op),
            PreflightOutcome::DisabledWithReason
        );
    }

    /// An input a pending operation holds disables the withdrawal with the reason, as a state
    /// that cannot fund does: the withdrawal itself would be refused until that operation
    /// settles. Both preflight entry points present errors through this one classification.
    #[test]
    fn an_input_held_by_a_pending_operation_is_disabled_with_reason() {
        let held = PlatformWalletError::PendingOperationInProgress {
            operation: "an-operation".to_string(),
        };
        assert_eq!(
            classify_preflight_error(&held),
            PreflightOutcome::DisabledWithReason
        );
    }

    // ---- Calls from inside a wallet callback --------------------------------
    //
    // A wallet callback runs on this crate's runtime. Blocking on the runtime
    // again from there panics, and the iOS profiles abort on a panic, so both
    // exports must refuse before they block.

    #[test]
    fn should_refuse_an_amount_preflight_called_on_the_runtime() {
        let mut out = WithdrawalAmountPreflightFFI {
            can_withdraw: true,
            amount: 1,
            estimated_fee: 1,
            input_count: 1,
            min_withdrawable: 1,
            max_withdrawable: 1,
        };

        let result = crate::runtime::runtime().block_on(async {
            unsafe { platform_address_wallet_preflight_withdrawal_amount(0, 0, 1, 1, &mut out) }
        });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        // `out` is left as the caller passed it.
        assert!(out.can_withdraw);
        assert_eq!(out.amount, 1);
    }

    #[test]
    fn should_refuse_an_amount_withdrawal_called_on_the_runtime() {
        let address =
            std::ffi::CString::new("yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA").expect("no interior NUL");
        let mut out = PlatformAddressChangeSetFFI::empty();
        // Never dereferenced: the call is refused before the signer is used.
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();

        let result = crate::runtime::runtime().block_on(async {
            unsafe {
                platform_address_wallet_withdraw_amount_to_address(
                    0,
                    0,
                    1,
                    address.as_ptr(),
                    1,
                    signer,
                    &mut out,
                )
            }
        });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
    }

    // ---- Preflight of a requested amount ------------------------------------

    #[test]
    fn should_report_the_plan_of_a_requested_amount() {
        let first = dpp::address_funds::PlatformAddress::P2pkh([1; 20]);
        let second = dpp::address_funds::PlatformAddress::P2pkh([2; 20]);
        let plan = WithdrawalPlan {
            inputs: [(first, 300), (second, 200)].into_iter().collect(),
            fee_strategy: vec![],
            net_withdrawable: 500,
            estimated_fee: 7,
            min_withdrawable: 100,
            max_withdrawable: 900,
        };

        let (preflight, reason) =
            withdrawal_amount_preflight(Ok(plan)).expect("a plan is not a structural failure");

        assert!(preflight.can_withdraw);
        assert_eq!(preflight.amount, 500);
        assert_eq!(preflight.estimated_fee, 7);
        assert_eq!(preflight.input_count, 2);
        assert_eq!(preflight.min_withdrawable, 100);
        assert_eq!(preflight.max_withdrawable, 900);
        assert_eq!(reason, None);
    }

    #[test]
    fn should_report_the_range_when_the_amount_is_outside_it() {
        let err = PlatformWalletError::WithdrawalAmountOutOfRange {
            requested: 1_000,
            min: 100,
            max: 900,
        };
        let expected_reason = err.to_string();

        let (preflight, reason) = withdrawal_amount_preflight(Err(err))
            .expect("an amount out of range is a normal preflight answer");

        assert!(!preflight.can_withdraw);
        assert_eq!(preflight.amount, 0);
        assert_eq!(preflight.min_withdrawable, 100);
        assert_eq!(preflight.max_withdrawable, 900);
        assert_eq!(reason, Some(expected_reason));
    }

    #[test]
    fn should_report_no_range_when_the_account_cannot_fund_any_withdrawal() {
        let err = PlatformWalletError::AddressOperation("no funded addresses".to_string());

        let (preflight, reason) = withdrawal_amount_preflight(Err(err))
            .expect("a can't-fund state is a normal preflight answer");

        assert!(!preflight.can_withdraw);
        assert_eq!(preflight.min_withdrawable, 0);
        assert_eq!(preflight.max_withdrawable, 0);
        assert!(reason.is_some());
    }

    #[test]
    fn should_keep_a_missing_wallet_a_structural_failure_for_a_requested_amount() {
        let err = PlatformWalletError::WalletNotFound("gone".to_string());

        assert!(matches!(
            withdrawal_amount_preflight(Err(err)),
            Err(PlatformWalletError::WalletNotFound(_))
        ));
    }
}
