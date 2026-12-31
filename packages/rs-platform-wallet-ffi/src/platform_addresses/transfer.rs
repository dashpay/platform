//! FFI bindings for platform address transfer operations.

use std::collections::BTreeMap;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use platform_wallet::wallet::platform_addresses::InputSelection;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::platform_address_types::*;
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle, VTableSigner};

use super::parse_input_selection;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::{guarded_write, keep, WritePanic};
use rs_sdk_ffi::wait_result::WaitEvidence;
use std::os::raw::c_char;
use std::ptr;

/// Transfer credits between platform addresses.
///
/// `signer_address_handle` is a `*mut SignerHandle` produced by
/// `dash_sdk_signer_create_with_ctx` (e.g. via `KeychainSigner.handle`)
/// and is consumed as `Signer<PlatformAddress>` for each input
/// address. The caller retains ownership of the handle; this function
/// does NOT destroy it.
///
/// ## Protocol version 16
///
/// `outputs` name P2PKH addresses only (see [`PlatformAddressFFI`]), and
/// from protocol version 16 no P2PKH or P2SH address may be credited, so
/// this entry point then pays to no accepted address. Use
/// [`platform_address_wallet_transfer_typed`], whose outputs carry an
/// address of any type; it also serves P2PKH outputs before 16.
///
/// The transfer is a pending operation of the wallet
/// (`platform_wallet_manager_pending_operations`): its signed bytes are
/// kept before they are first sent, the same bytes are sent again after a
/// restart, and the host hears through `on_pending_operation_resolved_fn`
/// when its outcome is proved. While its outcome is not known it holds its
/// account, against another transfer, and the addresses it takes from,
/// against every spend of the wallet. So besides its own errors a transfer
/// answers:
///
/// - `ErrorPendingOperationInProgress` (101): an earlier transfer from this
///   account, or an earlier spend from one of the named inputs, was sent and
///   its outcome is not known yet. With `Auto` inputs an earlier spend from
///   any address of the account counts, so that the same payment made again
///   does not go out from other addresses. Nothing was signed.
/// - `ErrorEarlierOperationExecuted` (102): an earlier transfer from this
///   account turns out to have executed. Nothing was signed; calling again
///   transfers again.
/// - `ErrorPendingOperationStore` (103): the operation could not be
///   recorded, so nothing was sent.
/// - `ErrorUnknown` (99), classed as not sent and not retryable, with a
///   message that says to check the balance: an earlier transfer from this
///   account was closed by this call with nothing to show whether it
///   executed. Nothing was signed. The refusal is made once; calling again
///   transfers.
///
/// An error whose delivery class is "maybe sent" usually leaves the
/// operation open, a node's own refusal included: the host must not transfer
/// again on its own, and a second call is refused with 101 until the first
/// is resolved. The class does not say whether the record is open; the
/// pending-operations list does.
///
/// On success `out_changeset` is empty when the result of the transfer
/// brought no balances and a proved block that holds its own transition
/// showed that it executed (`proved_by_later_read` in the evidence of the
/// `_with_wait_result` form: nothing else shows this write executed).
/// The wallet's own balances are then right, or become so with the next sync.
///
/// Free result with `platform_address_wallet_free_changeset`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_transfer(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    outputs: *const AddressBalanceEntryFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        TRANSFER_OPERATION,
        WritePanic::maybe_sent(TRANSFER_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            transfer_to_p2pkh_outputs(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
                outputs,
                outputs_count,
                fee_strategy,
                fee_strategy_count,
                signer_address_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_transfer`]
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
pub unsafe extern "C" fn platform_address_wallet_transfer_with_wait_result(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    outputs: *const AddressBalanceEntryFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TRANSFER_OPERATION,
        WritePanic::maybe_sent(TRANSFER_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            transfer_to_p2pkh_outputs(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
                outputs,
                outputs_count,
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
/// [`platform_address_wallet_transfer`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn transfer_to_p2pkh_outputs(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    outputs: *const AddressBalanceEntryFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    transfer(
        handle,
        account_index,
        || {
            parse_input_selection(
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
            )
        },
        || parse_outputs(outputs, outputs_count).map_err(PlatformWalletFFIResult::from),
        fee_strategy,
        fee_strategy_count,
        signer_address_handle,
        None,
        None,
        out_changeset,
        evidence,
    )
}

/// Transfer credits between platform addresses, paying outputs of any
/// address type.
///
/// Identical to [`platform_address_wallet_transfer`] except for `outputs`:
/// each names its destination as a [`PlatformAddressDestinationFFI`] (the
/// address's storage bytes, 21 or 33 bytes), so a P2PQKH or P2PQSH address
/// can be paid. Rust decodes every destination and refuses a malformed one,
/// or one named twice, with `ErrorInvalidParameter` before anything is
/// selected or signed. Whether an address of the decoded type may be
/// credited is the wallet's and the protocol's decision: from protocol
/// version 16 a P2PKH or P2SH output is refused with consensus error 10830.
/// Below it a P2PQKH or P2PQSH output is refused before anything is asked
/// or built, with `payment_delivery` `NotSent`:
/// `ErrorProtocolVersionNotActive` (70) when the network does not have the
/// address types yet, and `ErrorSdkPinnedBelowProtocolVersion` (75) when
/// this SDK is pinned below them.
///
/// The inputs are spent as on [`platform_address_wallet_transfer`]: from
/// P2PKH addresses only. To spend from the wallet's own P2PQKH addresses use
/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`].
///
/// It is a pending operation of the wallet, and answers for it, as
/// [`platform_address_wallet_transfer`] does.
///
/// Free result with `platform_address_wallet_free_changeset`.
///
/// # Safety
/// - `outputs` must point to `outputs_count` valid
///   [`PlatformAddressDestinationCreditFFI`] values (or be null when
///   `outputs_count` is 0), each destination's bytes readable for its
///   length for the duration of the call.
/// - The inputs, fee strategy, signer and `out_changeset` follow
///   [`platform_address_wallet_transfer`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_transfer_typed(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        TRANSFER_OPERATION,
        WritePanic::maybe_sent(TRANSFER_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            transfer_to_typed_outputs(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
                outputs,
                outputs_count,
                fee_strategy,
                fee_strategy_count,
                signer_address_handle,
                out_changeset,
                evidence,
            )
        },
    )
}

/// [`platform_address_wallet_transfer_typed`]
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
pub unsafe extern "C" fn platform_address_wallet_transfer_typed_with_wait_result(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        TRANSFER_OPERATION,
        WritePanic::maybe_sent(TRANSFER_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            transfer_to_typed_outputs(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
                outputs,
                outputs_count,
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
/// [`platform_address_wallet_transfer_typed`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn transfer_to_typed_outputs(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    transfer(
        handle,
        account_index,
        || {
            parse_input_selection(
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                nonce_inputs,
                nonce_inputs_count,
            )
        },
        || parse_destination_credits(outputs, outputs_count).map_err(PlatformWalletFFIResult::from),
        fee_strategy,
        fee_strategy_count,
        signer_address_handle,
        None,
        None,
        out_changeset,
        evidence,
    )
}

/// Transfer credits between platform addresses, spending from the wallet's
/// own P2PQKH addresses as well as its P2PKH ones.
///
/// Identical to [`platform_address_wallet_transfer_typed`] except for the
/// inputs: they are typed as the outputs are, and it signs for both kinds.
/// `signer_address_handle` signs for P2PKH addresses as there. The P2PQKH addresses the wallet holds are signed for
/// in Rust, with keys derived from the wallet's seed, which is read through
/// `mnemonic_resolver_handle` for this call and wiped after it.
///
/// `input_type` says where the credits come from:
/// - `Auto`: the wallet chooses among the account's addresses of both kinds.
///   It asks Platform for the balance of each of them by name, the unused
///   ones included. While the network is below protocol version 16, which
///   has no P2PQKH addresses, it chooses among the P2PKH ones alone.
/// - `Explicit`: from the `explicit_inputs_count` addresses in
///   `explicit_inputs`, taking `credits` from each; the nonces are fetched.
///   The credits taken must add up to the credits of the outputs. No
///   network below protocol version 16 accepts a P2PQKH input or output.
/// - `ExplicitWithNonces` is refused with `ErrorInvalidParameter`.
///
/// A fee-strategy index refers to the inputs or outputs in canonical address
/// order, not in the order of the supplied arrays; P2PKH addresses sort
/// before P2PQKH ones. Without a fee strategy the fee is taken from input 0
/// in that order, whose address must hold it on top of the credits taken.
///
/// The mnemonic is read only when the transfer may spend from a P2PQKH
/// address the wallet holds: one is named in `explicit_inputs`, or under
/// `Auto` the account has any and the network has the address type.
/// Otherwise the resolver is not asked, and the call goes on as
/// [`platform_address_wallet_transfer_typed`]. That is so for every transfer
/// from P2PKH addresses on a host that does not store P2PQKH addresses,
/// where the wallet holds none.
///
/// On success `out_changeset` lists the wallet's P2PKH addresses the
/// transfer changed, as on the other transfer exports, and is empty when it
/// changed none. It never lists a P2PQKH address, which does not fit its
/// rows: read the new balances and nonces of those with
/// `platform_address_wallet_p2pqkh_addresses` (no network call, no seed)
/// after every transfer through this export. The wallet has recorded them by
/// then, unless the node asked for them was behind the block that holds the
/// transfer: they are recorded later, and the pending operation stays open
/// until they are.
///
/// Refused with nothing sent, and `payment_delivery` `NotSent`, when
/// `explicit_inputs` names a P2PQKH address the wallet does not hold or the
/// network does not have the address type for, when the mnemonic is not this
/// wallet's, and when the wallet was removed before the transfer was sent:
/// before the call, while the mnemonic was read or while the host signed. A
/// removal that comes during the send waits for the send, and not for its
/// result. The transfer is a pending operation of the wallet, and answers for
/// it, as [`platform_address_wallet_transfer`] does. A
/// mnemonic that cannot be read stops the transfer as well, with `Unknown`,
/// as every failure at this boundary. For a P2PQKH input where the address
/// type is missing the code says why: `ErrorProtocolVersionNotActive` (70)
/// when the network does not have it yet, and
/// `ErrorSdkPinnedBelowProtocolVersion` (75) when this SDK is pinned below it.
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
/// - The outputs, fee strategy, signer and `out_changeset` follow
///   [`platform_address_wallet_transfer_typed`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_transfer_typed_with_mnemonic_resolver(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        TRANSFER_OPERATION,
        WritePanic::maybe_sent(TRANSFER_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            transfer_typed_with_resolver(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                outputs,
                outputs_count,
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

/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`]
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
pub unsafe extern "C" fn platform_address_wallet_transfer_typed_with_mnemonic_resolver_with_wait_result(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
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
            transfer_typed_with_resolver(
                handle,
                account_index,
                input_type,
                explicit_inputs,
                explicit_inputs_count,
                outputs,
                outputs_count,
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
/// [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn transfer_typed_with_resolver(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const PlatformAddressDestinationCreditFFI,
    explicit_inputs_count: usize,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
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
        None,
        out_changeset,
        evidence,
    )
}

/// What the transfer exports are called in a refusal and in the report of a
/// panic: one name, for the guard at each export and for the body they share.
pub(crate) const TRANSFER_OPERATION: &str = "platform address transfer";

/// What a host does after a transfer panicked: the panic may have come after
/// the broadcast.
pub(super) const TRANSFER_PANIC_GUIDANCE: &str =
    "The transfer may have been sent. Do not retry it: sync \
     the platform addresses and check their balances first.";

/// Body of the transfer exports, which keeps the evidence of the transfer's wait in
/// `evidence`; `decode_inputs` and `decode_outputs` marshal
/// the export's inputs and outputs into what the wallet takes. With a
/// `mnemonic_resolver_handle` the transfer also signs for the `P2pqkh`
/// addresses the wallet holds, and with `max_fee_credits` it is refused
/// before anything is signed when it would keep more than that for its fee.
///
/// # Safety
/// As [`platform_address_wallet_transfer`], and a `mnemonic_resolver_handle`
/// as on [`platform_address_wallet_transfer_typed_with_mnemonic_resolver`].
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn transfer(
    handle: Handle,
    account_index: u32,
    decode_inputs: impl FnOnce() -> Result<InputSelection, PlatformWalletFFIResult>,
    decode_outputs: impl FnOnce() -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletFFIResult>,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    mnemonic_resolver_handle: Option<*mut MnemonicResolverHandle>,
    max_fee_credits: Option<Credits>,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_changeset);
    // Sentinel first: output/input parsing, the wallet lookup, and the async
    // transfer below are all fallible. See
    // `PlatformAddressChangeSetFFI::empty` for the double-free rationale.
    *out_changeset = PlatformAddressChangeSetFFI::empty();
    check_ptr!(signer_address_handle);

    // Blocking on the runtime panics inside a Tokio context (a wallet
    // callback runs on it), and the panic cannot unwind through `extern "C"`:
    // refused before anything is decoded or signed, the changeset left empty.
    if let Err(result) = ensure_not_on_runtime(TRANSFER_OPERATION) {
        return result;
    }

    let output_map = unwrap_result_or_return!(decode_outputs());

    let input_selection = unwrap_result_or_return!(decode_inputs());

    let fee = parse_fee_strategy(fee_strategy, fee_strategy_count);

    // Clone the wallet out of handle storage so the read lock is released
    // before the long-running transfer, then poll on a worker thread
    // (8 MB stack): the transfer future verifies the execution proof, and
    // GroveDB proof verification recurses past the ~512 KB stacks of iOS
    // dispatch / Swift-concurrency threads (see runtime.rs) — polling it
    // on the calling thread crashes with EXC_BAD_ACCESS after the funds
    // already moved on-chain. Round-trip the signer pointer through
    // `usize` so the future's capture is `Send + 'static`; the caller
    // guarantees the handle outlives this synchronously-awaited call.
    let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.clone());
    let wallet = unwrap_option_or_return!(option);

    // The first step, before the seed question and the host's keychain are waited for: another
    // transfer that is sent and settled meanwhile counts as an earlier one.
    let begun = unwrap_result_or_return!(wallet.begin_transfer(
        account_index,
        input_selection,
        output_map,
        fee,
        max_fee_credits,
    ));

    let (begun, seed) = match mnemonic_resolver_handle {
        None => (begun, None),
        Some(resolver) => {
            // Let the wallet refuse known invalid destinations before accessing the keychain.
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
    let signer_addr = signer_address_handle as usize;
    let result = block_on_worker(async move {
        let address_signer: &VTableSigner = unsafe { &*(signer_addr as *const VTableSigner) };
        begun.send_with_p2pqkh_seed(seed, address_signer).await
    });
    let changeset = keep(evidence, unwrap_result_or_return!(result));
    *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::runtime;
    use crate::test_fixtures::{
        assert_overtaken, expect_balances, message, mock_manager_over,
        mock_sdk as unseeded_mock_sdk, noop_persister, p2pqkh_storing_persister, wallet_over,
        CountingResolver, HostSigner,
    };
    use dpp::version::PlatformVersion;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use platform_wallet::wallet::platform_addresses::PlatformAddressWallet;

    /// A mock SDK on a network at protocol version `network`. A transfer asks
    /// which version the network runs before it pays to an address, and a
    /// mock SDK answers that only with a version a test gave it.
    fn mock_sdk_on_network_at(network: u32) -> dash_sdk::Sdk {
        let sdk = unseeded_mock_sdk();
        sdk.mock_verified_protocol_version(network)
            .expect("a mock SDK takes a verified version");
        sdk
    }

    /// [`mock_sdk_on_network_at`] the latest protocol version.
    fn mock_sdk() -> dash_sdk::Sdk {
        mock_sdk_on_network_at(PlatformVersion::latest().protocol_version)
    }

    /// A platform-address wallet handle over a mock SDK, on a network at
    /// protocol version `network`, whose account holds no credits, and the
    /// call `transfer_typed` makes with `outputs`.
    fn transfer_typed(
        network: u32,
        outputs: &[PlatformAddressDestinationCreditFFI],
    ) -> PlatformWalletFFIResult {
        let manager = mock_manager_over(mock_sdk_on_network_at(network), noop_persister());
        let wallet = runtime().block_on(async {
            manager
                .create_wallet_from_seed_bytes(
                    dashcore::Network::Testnet,
                    &[42; 64],
                    key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
                    Some(0),
                )
                .await
                .expect("create wallet")
        });
        let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.platform().clone());
        let signer = crate::test_fixtures::refusing_signer();
        let mut changeset = PlatformAddressChangeSetFFI::empty();
        let result = unsafe {
            platform_address_wallet_transfer_typed(
                handle,
                0,
                InputSelectionType::Auto,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                outputs.as_ptr(),
                outputs.len(),
                std::ptr::null(),
                0,
                signer,
                &mut changeset,
            )
        };
        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
        assert!(changeset.updated.is_null());
        result
    }

    fn output(bytes: &[u8]) -> PlatformAddressDestinationCreditFFI {
        PlatformAddressDestinationCreditFFI {
            destination: PlatformAddressDestinationFFI {
                bytes: bytes.as_ptr(),
                len: bytes.len(),
            },
            credits: 1_000_000,
        }
    }

    /// A destination of either storage length passes the typed export's
    /// marshalling and reaches the wallet's transfer builder: its AUTO input
    /// selection, which takes the outputs, asks Platform for the account's
    /// balances (and the mock SDK, holding no expectation, fails that
    /// request). A P2PKH destination reaches it too, on a network that still
    /// credits one: refusing it from protocol version 16 is the wallet's
    /// job, with the protocol's rule, not the export's. A malformed
    /// destination never gets that far: the export refuses it.
    #[test]
    fn should_hand_a_p2pqkh_destination_to_the_transfer_builder() {
        let since = PlatformAddress::P2pqkh([0; 32]).initial_protocol_version();
        let p2pqkh = PlatformAddress::P2pqkh([0x33; 32]).to_bytes();
        let p2pkh = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
        for (network, destination) in [(since, &p2pqkh), (since - 1, &p2pkh)] {
            let result = transfer_typed(network, &[output(destination)]);
            assert_ne!(
                result.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
            let reached = message(&result);
            assert!(reached.contains("GetAddressesInfosRequest"), "{reached}");
        }

        let mut padded = p2pqkh.clone();
        padded.push(0);
        let result = transfer_typed(since, &[output(&padded)]);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(
            message(&result).starts_with("output 0: invalid platform address"),
            "{}",
            message(&result)
        );
    }

    /// Called from inside the runtime the transfer blocks on (as from a
    /// wallet callback, or a Tokio task of the host's), both transfer exports
    /// refuse with `ErrorWalletOperation` instead of panicking there, and
    /// leave the changeset as the empty sentinel. Nothing is decoded first,
    /// so no handle or output needs to be valid.
    #[test]
    fn should_refuse_a_transfer_called_from_inside_the_runtime() {
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let dirty = || PlatformAddressChangeSetFFI {
            updated: std::ptr::NonNull::dangling().as_ptr(),
            updated_count: 7,
        };
        let (typed, typed_changeset, fixed, fixed_changeset) = runtime().block_on(async {
            let mut typed_changeset = dirty();
            let typed = unsafe {
                platform_address_wallet_transfer_typed(
                    Handle::MAX,
                    0,
                    InputSelectionType::Auto,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    signer,
                    &mut typed_changeset,
                )
            };
            let mut fixed_changeset = dirty();
            let fixed = unsafe {
                platform_address_wallet_transfer(
                    Handle::MAX,
                    0,
                    InputSelectionType::Auto,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    signer,
                    &mut fixed_changeset,
                )
            };
            (typed, typed_changeset, fixed, fixed_changeset)
        });
        for (result, changeset) in [(typed, typed_changeset), (fixed, fixed_changeset)] {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            assert!(
                message(&result).contains("cannot block inside a Tokio runtime"),
                "{}",
                message(&result)
            );
            assert!(changeset.updated.is_null());
            assert_eq!(changeset.updated_count, 0);
        }
    }

    const FUNDED: Credits = 50_000_000_000;

    /// The call with the mnemonic resolver: `inputs` each give the credits of
    /// one output, or the wallet chooses them when `inputs` is `None`.
    fn transfer_with_resolver(
        wallet: &PlatformAddressWallet,
        inputs: Option<&[PlatformAddress]>,
        signer: &HostSigner,
        resolver: &CountingResolver,
    ) -> PlatformWalletFFIResult {
        let destination = PlatformAddress::P2pqkh([0x33; 32]);
        transfer_to_with_resolver(destination, wallet, inputs, signer, resolver)
    }

    fn transfer_to_with_resolver(
        destination: PlatformAddress,
        wallet: &PlatformAddressWallet,
        inputs: Option<&[PlatformAddress]>,
        signer: &HostSigner,
        resolver: &CountingResolver,
    ) -> PlatformWalletFFIResult {
        let credits = 1_000_000;
        let input_bytes: Vec<Vec<u8>> = inputs
            .unwrap_or_default()
            .iter()
            .map(PlatformAddress::to_bytes)
            .collect();
        let typed_inputs: Vec<_> = input_bytes.iter().map(|bytes| output(bytes)).collect();
        let destination = destination.to_bytes();
        let mut paid = output(&destination);
        paid.credits = credits * typed_inputs.len().max(1) as u64;

        let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
        let signer_handle = signer.handle();
        let resolver_handle = resolver.handle();
        let mut changeset = PlatformAddressChangeSetFFI {
            updated: std::ptr::NonNull::dangling().as_ptr(),
            updated_count: 7,
        };
        let result = unsafe {
            platform_address_wallet_transfer_typed_with_mnemonic_resolver(
                handle,
                0,
                match inputs {
                    Some(_) => InputSelectionType::Explicit,
                    None => InputSelectionType::Auto,
                },
                typed_inputs.as_ptr(),
                typed_inputs.len(),
                &paid,
                1,
                std::ptr::null(),
                0,
                signer_handle,
                resolver_handle,
                &mut changeset,
            )
        };
        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
        unsafe {
            rs_sdk_ffi::dash_sdk_signer_destroy(signer_handle);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver_handle);
        }
        assert!(changeset.updated.is_null());
        assert_eq!(changeset.updated_count, 0);
        result
    }

    /// The mock SDK answers the nonce lookup, and neither the broadcast nor
    /// the result wait, so a transfer that was signed for every input is sent
    /// and its outcome stays unknown.
    fn assert_signed_and_sent(result: &PlatformWalletFFIResult) {
        let message = message(result);
        assert!(
            message.contains("WaitForStateTransitionResultRequest"),
            "{message}"
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
    }

    /// A transfer from addresses of both kinds: the seed behind the resolver
    /// signs for the wallet's `P2pqkh` address, the host signer for the
    /// `P2pkh` one and for nothing else.
    #[test]
    fn should_sign_for_its_p2pqkh_input_from_the_seed_and_for_the_other_through_the_host() {
        let sdk = mock_sdk();
        let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
        let own = wallet.p2pqkh_addresses()[2].address();
        let classical = PlatformAddress::P2pkh([0x11; 20]);
        expect_balances(&sdk, &[(classical, FUNDED), (own, FUNDED)]);

        let signer = HostSigner::default();
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let result = transfer_with_resolver(&wallet, Some(&[own, classical]), &signer, &resolver);
        assert_signed_and_sent(&result);
        assert_eq!(resolver.asked(), 1);
        assert_eq!(signer.asked(), vec![vec![0x11; 20]]);
    }

    /// While the outcome of a transfer is not known, the next one from the
    /// account answers with the code of a pending operation, as not sent, and
    /// the host is not asked to sign it.
    #[test]
    fn should_refuse_a_second_transfer_while_the_outcome_of_the_first_is_not_known() {
        let sdk = mock_sdk();
        let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
        let classical = PlatformAddress::P2pkh([0x11; 20]);
        let other = PlatformAddress::P2pkh([0x12; 20]);
        for address in [classical, other] {
            expect_balances(&sdk, &[(address, FUNDED)]);
        }
        let resolver = CountingResolver::new(None);
        let sent = transfer_with_resolver(
            &wallet,
            Some(&[classical]),
            &HostSigner::default(),
            &resolver,
        );
        assert_signed_and_sent(&sent);

        let signer = HostSigner::default();
        let refused = transfer_with_resolver(&wallet, Some(&[other]), &signer, &resolver);

        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorPendingOperationInProgress,
            "{}",
            message(&refused)
        );
        assert_eq!(
            refused.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(signer.asked().is_empty());
    }

    /// Another transfer of the account is recorded, executes and is closed
    /// while the host looks up the recovery phrase: this one was asked for
    /// before, so it is told and not paid as well.
    #[test]
    fn should_refuse_a_transfer_overtaken_while_the_mnemonic_was_read() {
        let sdk = mock_sdk();
        let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
        let own = wallet.p2pqkh_addresses()[2].address();
        let classical = PlatformAddress::P2pkh([0x11; 20]);
        expect_balances(&sdk, &[(classical, FUNDED), (own, FUNDED)]);
        let other = wallet.clone();
        let resolver =
            CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC)).meanwhile(move || {
                let begun = other
                    .begin_transfer(
                        0,
                        InputSelection::Explicit([(classical, 1_000_000)].into()),
                        [(PlatformAddress::P2pqkh([0x33; 32]), 1_000_000)].into(),
                        unsafe { parse_fee_strategy(ptr::null(), 0) },
                        None,
                    )
                    .expect("begun");
                runtime().block_on(begun.execute_for_test());
            });

        let signer = HostSigner::default();
        let refused = transfer_with_resolver(&wallet, Some(&[own, classical]), &signer, &resolver);
        assert_overtaken(&refused, &signer, &resolver);
    }

    /// With the inputs left to the wallet, its `P2pqkh` addresses are
    /// candidates: the funded one is found, spent from and signed for.
    #[test]
    fn should_spend_a_funded_p2pqkh_address_when_the_wallet_chooses_the_inputs() {
        let sdk = mock_sdk();
        let wallet = wallet_over(sdk.clone(), p2pqkh_storing_persister());
        let balances: Vec<(PlatformAddress, Credits)> = wallet
            .p2pqkh_addresses()
            .iter()
            .enumerate()
            .map(|(index, record)| (record.address(), if index == 5 { FUNDED } else { 0 }))
            .collect();
        expect_balances(&sdk, &balances);
        expect_balances(&sdk, &balances[5..6]);

        let signer = HostSigner::default();
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let result = transfer_with_resolver(&wallet, None, &signer, &resolver);
        assert_signed_and_sent(&result);
        assert_eq!(resolver.asked(), 1);
        assert!(signer.asked().is_empty());
    }

    /// The host's keychain is left alone when no `P2pqkh` address of the
    /// wallet can be spent from: only a `P2pkh` address is named, or the host
    /// stores no `P2pqkh` addresses and the wallet holds none. The transfer
    /// then goes as without a resolver.
    #[test]
    fn should_read_no_mnemonic_for_a_transfer_that_spends_no_p2pqkh_address() {
        let classical = PlatformAddress::P2pkh([0x11; 20]);
        for persister in [p2pqkh_storing_persister(), noop_persister()] {
            let sdk = mock_sdk();
            let wallet = wallet_over(sdk.clone(), persister);
            expect_balances(&sdk, &[(classical, FUNDED)]);
            let signer = HostSigner::default();
            let resolver = CountingResolver::new(None);
            let result = transfer_with_resolver(&wallet, Some(&[classical]), &signer, &resolver);
            assert_signed_and_sent(&result);
            assert_eq!(resolver.asked(), 0);
            assert_eq!(signer.asked(), vec![vec![0x11; 20]]);
        }

        let wallet = wallet_over(mock_sdk(), noop_persister());
        let resolver = CountingResolver::new(None);
        let result = transfer_with_resolver(&wallet, None, &HostSigner::default(), &resolver);
        assert!(message(&result).contains("GetAddressesInfosRequest"));
        assert_eq!(resolver.asked(), 0);
    }

    /// A `P2pqkh` input the wallet does not hold is refused before the network
    /// is asked, no mnemonic is read for it and the host is not asked to sign,
    /// whether or not the host stores such addresses.
    #[test]
    fn should_not_spend_a_p2pqkh_address_the_wallet_does_not_hold() {
        let foreign = PlatformAddress::P2pqkh([0x22; 32]);
        for persister in [p2pqkh_storing_persister(), noop_persister()] {
            let wallet = wallet_over(mock_sdk(), persister);
            let signer = HostSigner::default();
            let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
            let result = transfer_with_resolver(&wallet, Some(&[foreign]), &signer, &resolver);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            let message = message(&result);
            assert!(message.contains("nothing was sent"), "{message}");
            assert_eq!(resolver.asked(), 0);
            assert!(signer.asked().is_empty());
        }
    }

    /// Below the protocol version that has `P2pqkh` addresses no mnemonic is
    /// read. The wallet chooses among its `P2pkh` addresses alone, and refuses
    /// a `P2pqkh` one named to it, also when it holds it.
    #[test]
    fn should_read_no_mnemonic_where_the_address_type_does_not_exist() {
        let since = PlatformAddress::P2pqkh([0; 32]).initial_protocol_version();
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_version(PlatformVersion::get(since - 1).expect("the version before"))
            .build()
            .expect("mock sdk");
        sdk.mock_verified_protocol_version(since - 1)
            .expect("a mock SDK takes a verified version");
        let wallet = wallet_over(sdk, p2pqkh_storing_persister());
        assert!(!wallet.p2pqkh_addresses().is_empty());

        let resolver = CountingResolver::new(None);
        // Nothing pays to a `P2pqkh` address there either.
        let destination = PlatformAddress::P2pkh([0x33; 20]);
        let signer = HostSigner::default();
        let result = transfer_to_with_resolver(destination, &wallet, None, &signer, &resolver);
        let message = message(&result);
        assert!(message.contains("GetAddressesInfosRequest"), "{message}");

        let own = wallet.p2pqkh_addresses()[0].address();
        let refused =
            transfer_with_resolver(&wallet, Some(&[own]), &HostSigner::default(), &resolver);
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorSdkPinnedBelowProtocolVersion
        );
        assert_eq!(
            refused.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert_eq!(resolver.asked(), 0);
    }

    /// A network proven below the address type is told apart from a pinned SDK:
    /// the host can wait for the one and has to change the other.
    #[test]
    fn should_say_when_the_network_does_not_have_the_address_type_yet() {
        let since = PlatformAddress::P2pqkh([0; 32]).initial_protocol_version();
        // Without proofs the mock does not ask for the version it was given.
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_proofs(false)
            .build()
            .expect("mock sdk");
        sdk.mock_verified_protocol_version(since - 1)
            .expect("a mock SDK takes a verified version");
        let wallet = wallet_over(sdk, p2pqkh_storing_persister());

        let resolver = CountingResolver::new(None);
        let own = wallet.p2pqkh_addresses()[0].address();
        let refused =
            transfer_with_resolver(&wallet, Some(&[own]), &HostSigner::default(), &resolver);
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorProtocolVersionNotActive
        );
        assert_eq!(
            refused.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert_eq!(resolver.asked(), 0);
    }

    /// A payment to a post-quantum address of either type, from inputs the
    /// wallet chooses, is refused on a network that does not have the types
    /// yet with the same code, and as not sent: the host may let the person
    /// pay another address at once.
    #[test]
    fn should_say_nothing_was_sent_to_a_post_quantum_address_the_network_does_not_have() {
        let since = PlatformAddress::P2pqkh([0; 32]).initial_protocol_version();
        for destination in [
            PlatformAddress::P2pqkh([0x33; 32]),
            PlatformAddress::P2pqsh([0x33; 32]),
        ] {
            // Without proofs the mock does not ask for the version it was given.
            let sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(dashcore::Network::Testnet)
                .with_proofs(false)
                .build()
                .expect("mock sdk");
            sdk.mock_verified_protocol_version(since - 1)
                .expect("a mock SDK takes a verified version");
            let wallet = wallet_over(sdk, p2pqkh_storing_persister());

            let signer = HostSigner::default();
            let resolver = CountingResolver::new(None);
            let refused = transfer_to_with_resolver(destination, &wallet, None, &signer, &resolver);
            assert_eq!(
                refused.code,
                PlatformWalletFFIResultCode::ErrorProtocolVersionNotActive,
                "{destination}"
            );
            assert_eq!(
                refused.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent,
                "{destination}"
            );
            assert_eq!(resolver.asked(), 0);
            assert!(signer.asked().is_empty());
        }
    }

    #[test]
    fn should_refuse_a_deprecated_output_before_reading_the_mnemonic_for_a_held_p2pqkh_input() {
        let latest = PlatformVersion::latest();
        let pinned = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_version(latest)
            .build()
            .unwrap();
        pinned
            .mock_verified_protocol_version(latest.protocol_version)
            .unwrap();
        let cold = mock_sdk();
        assert!(cold.protocol_version_number() < latest.protocol_version);
        for sdk in [cold, pinned] {
            let version = sdk.protocol_version_number();
            let wallet = wallet_over(sdk, p2pqkh_storing_persister());
            let own = [wallet.p2pqkh_addresses()[0].address()];
            for destination in [
                PlatformAddress::P2pkh([0x33; 20]),
                PlatformAddress::P2sh([0x33; 20]),
            ] {
                for inputs in [Some(own.as_slice()), None] {
                    let signer = HostSigner::default();
                    let resolver = CountingResolver::new(None);
                    let refused =
                        transfer_to_with_resolver(destination, &wallet, inputs, &signer, &resolver);
                    assert_eq!(
                        resolver.asked(),
                        0,
                        "SDK {version}, {destination}: {}",
                        message(&refused)
                    );
                    assert_eq!(refused.consensus_code, 10830);
                    assert_eq!(
                        refused.payment_delivery,
                        PlatformWalletFFIPaymentDelivery::NotSent
                    );
                    assert!(signer.asked().is_empty());
                }
            }
        }
    }

    /// A mnemonic the host cannot give, and one of another wallet, stop the
    /// transfer before the input balances and nonces are fetched or anything
    /// is sent.
    #[test]
    fn should_refuse_a_missing_mnemonic_and_one_of_another_wallet() {
        const OTHER: &str = "legal winner thank year wave sausage worth useful legal winner \
                             thank yellow";
        let wallet = wallet_over(mock_sdk(), p2pqkh_storing_persister());
        let own = wallet.p2pqkh_addresses()[0].address();
        for (phrase, delivery) in [
            (None, PlatformWalletFFIPaymentDelivery::Unknown),
            (Some(OTHER), PlatformWalletFFIPaymentDelivery::NotSent),
        ] {
            let signer = HostSigner::default();
            let resolver = CountingResolver::new(phrase);
            let result = transfer_with_resolver(&wallet, Some(&[own]), &signer, &resolver);
            assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(result.payment_delivery, delivery);
            assert!(!message(&result).contains("GetAddressesInfosRequest"));
            assert_eq!(resolver.asked(), 1);
            assert!(signer.asked().is_empty());
        }
    }

    /// Malformed arguments are refused before the mnemonic is read.
    #[test]
    fn should_refuse_malformed_arguments_before_the_mnemonic_is_read() {
        let wallet = wallet_over(mock_sdk(), p2pqkh_storing_persister());
        let own = wallet.p2pqkh_addresses()[0].address().to_bytes();
        let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.clone());
        let host = HostSigner::default();
        let signer = host.handle();
        let counting = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let resolver = counting.handle();
        let destination = PlatformAddress::P2pqkh([0x33; 32]).to_bytes();
        let paid = output(&destination);
        let call = |input_type,
                    inputs: &[PlatformAddressDestinationCreditFFI],
                    resolver: *mut MnemonicResolverHandle| {
            let mut changeset = PlatformAddressChangeSetFFI::empty();
            unsafe {
                platform_address_wallet_transfer_typed_with_mnemonic_resolver(
                    handle,
                    0,
                    input_type,
                    inputs.as_ptr(),
                    inputs.len(),
                    &paid,
                    1,
                    std::ptr::null(),
                    0,
                    signer,
                    resolver,
                    &mut changeset,
                )
            }
        };

        for (inputs, refusal) in [
            (
                vec![output(&own[..own.len() - 1])],
                "input 0: invalid platform address",
            ),
            (vec![output(&own), output(&own)], "Duplicate input address"),
        ] {
            let result = call(InputSelectionType::Explicit, &inputs, resolver);
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
            assert!(
                message(&result).starts_with(refusal),
                "{}",
                message(&result)
            );
        }
        let result = call(
            InputSelectionType::ExplicitWithNonces,
            &[output(&own)],
            resolver,
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        let result = call(InputSelectionType::Auto, &[], std::ptr::null_mut());
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(counting.asked(), 0);

        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
        unsafe {
            rs_sdk_ffi::dash_sdk_signer_destroy(signer);
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
        }
    }
}
