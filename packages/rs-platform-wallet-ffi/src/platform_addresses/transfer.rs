//! FFI bindings for platform address transfer operations.

use std::collections::BTreeMap;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::platform_address_types::*;
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use super::parse_input_selection;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};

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
    transfer(
        handle,
        account_index,
        input_type,
        explicit_inputs,
        explicit_inputs_count,
        nonce_inputs,
        nonce_inputs_count,
        || parse_outputs(outputs, outputs_count).map_err(PlatformWalletFFIResult::from),
        fee_strategy,
        fee_strategy_count,
        signer_address_handle,
        out_changeset,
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
///
/// The inputs are spent as on [`platform_address_wallet_transfer`]:
/// signing for a P2PQKH input is not supported yet.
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
    transfer(
        handle,
        account_index,
        input_type,
        explicit_inputs,
        explicit_inputs_count,
        nonce_inputs,
        nonce_inputs_count,
        || parse_destination_credits(outputs, outputs_count).map_err(PlatformWalletFFIResult::from),
        fee_strategy,
        fee_strategy_count,
        signer_address_handle,
        out_changeset,
    )
}

/// Body of the transfer exports; `decode_outputs` marshals the export's
/// outputs into the map the wallet takes.
///
/// # Safety
/// As [`platform_address_wallet_transfer`].
#[allow(clippy::too_many_arguments)]
unsafe fn transfer(
    handle: Handle,
    account_index: u32,
    input_type: InputSelectionType,
    explicit_inputs: *const ExplicitInputFFI,
    explicit_inputs_count: usize,
    nonce_inputs: *const ExplicitInputWithNonceFFI,
    nonce_inputs_count: usize,
    decode_outputs: impl FnOnce() -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletFFIResult>,
    fee_strategy: *const FeeStrategyStepFFI,
    fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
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
    if let Err(result) = ensure_not_on_runtime("platform address transfer") {
        return result;
    }

    let output_map = unwrap_result_or_return!(decode_outputs());

    let input_selection = unwrap_result_or_return!(parse_input_selection(
        input_type,
        explicit_inputs,
        explicit_inputs_count,
        nonce_inputs,
        nonce_inputs_count,
    ));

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
    let signer_addr = signer_address_handle as usize;
    let result = block_on_worker(async move {
        let address_signer: &VTableSigner = unsafe { &*(signer_addr as *const VTableSigner) };
        wallet
            .transfer(
                account_index,
                input_selection,
                output_map,
                fee,
                None, // platform_version -> wallet SDK version
                address_signer,
            )
            .await
    });
    let changeset = unwrap_result_or_return!(result);
    *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::runtime;
    use std::ffi::CStr;

    fn message(result: &PlatformWalletFFIResult) -> String {
        assert!(!result.message.is_null(), "a failure carries a message");
        unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned()
    }

    /// A platform-address wallet handle over a mock SDK whose account holds
    /// no credits, and the call `transfer_typed` makes with `outputs`.
    fn transfer_typed(outputs: &[PlatformAddressDestinationCreditFFI]) -> PlatformWalletFFIResult {
        let manager = crate::test_fixtures::mock_manager();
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
    /// request). A P2PKH destination reaches it too: refusing it from
    /// protocol version 16 is the protocol's job, not the export's. A
    /// malformed destination never gets that far: the export refuses it.
    #[test]
    fn should_hand_a_p2pqkh_destination_to_the_transfer_builder() {
        let p2pqkh = PlatformAddress::P2pqkh([0x33; 32]).to_bytes();
        let p2pkh = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
        for destination in [&p2pqkh, &p2pkh] {
            let result = transfer_typed(&[output(destination)]);
            assert_ne!(
                result.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
            let reached = message(&result);
            assert!(reached.contains("GetAddressesInfosRequest"), "{reached}");
        }

        let mut padded = p2pqkh.clone();
        padded.push(0);
        let result = transfer_typed(&[output(&padded)]);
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
}
