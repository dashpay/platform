//! Address credit withdrawal state transition
//!
//! This module provides FFI functions to withdraw credits from Platform addresses to Core (L1) addresses.

use crate::wait_result::{with_wait_result, WaitEvidence};
use dash_sdk::dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress,
};
use dash_sdk::dpp::dashcore::address::NetworkUnchecked;
use dash_sdk::dpp::dashcore::PrivateKey;
use dash_sdk::dpp::dashcore::{Address, Network};
use dash_sdk::dpp::fee::Credits;
use dash_sdk::dpp::identity::core_script::CoreScript;
use dash_sdk::dpp::withdrawal::Pooling;
use dash_sdk::platform::transition::address_credit_withdrawal::WithdrawAddressFundsWithWaitResult;
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::panic::{self, AssertUnwindSafe};
use std::str::FromStr;

use super::transfer::AddressSigner;
use crate::sdk::SDKWrapper;
use crate::types::{
    DashSDKAddressInfoEntry, DashSDKAddressInfoMap, DashSDKAddressTransferInput,
    DashSDKAddressTransferOutput, DashSDKPooling, SDKHandle,
};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

impl From<DashSDKPooling> for Pooling {
    fn from(p: DashSDKPooling) -> Self {
        match p {
            DashSDKPooling::Never => Pooling::Never,
            DashSDKPooling::IfAvailable => Pooling::IfAvailable,
            DashSDKPooling::Standard => Pooling::Standard,
        }
    }
}

/// Withdraw credits from Platform addresses to a Core (L1) address
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `inputs`: Array of input addresses with amounts and private keys
/// - `inputs_count`: Number of input entries
/// - `core_address`: Base58-encoded Dash Core address to withdraw to (null-terminated C string)
/// - `core_fee_per_byte`: Core network fee per byte (0 means the SDK's
///   `DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`, 144)
/// - `pooling`: Pooling strategy for the withdrawal
/// - `fee_from_input_index`: Which input index to deduct fees from (0-based, max 65535)
/// - `change_address`: Optional change address (Platform address bytes, null if not used)
/// - `change_address_len`: Length of change address bytes (0 if not used)
///
/// A change address is paid zero credits, an amount the protocol refuses as
/// below the minimum output: a change output needs its amount, which this
/// entry point cannot carry. Pass one through
/// [`dash_sdk_address_withdraw_funds_with_change_output`].
///
/// # Returns
/// DashSDKResult with data_type = AddressInfoMap containing updated address balances
///
/// # Safety
/// - All pointers must be valid and non-null (except change_address which can be null).
/// - Arrays must contain at least the specified count of elements.
/// - Private keys must be exactly 32 bytes.
/// - `core_address` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_address_withdraw_funds(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    pooling: DashSDKPooling,
    fee_from_input_index: u16,
    change_address: *const u8,
    change_address_len: usize,
) -> DashSDKResult {
    address_withdraw_funds(
        sdk_handle,
        inputs,
        inputs_count,
        core_address,
        core_fee_per_byte,
        pooling,
        fee_from_input_index,
        change_address,
        change_address_len,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_address_withdraw_funds`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_address_withdraw_funds`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_address_withdraw_funds_with_wait_result(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    pooling: DashSDKPooling,
    fee_from_input_index: u16,
    change_address: *const u8,
    change_address_len: usize,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        address_withdraw_funds(
            sdk_handle,
            inputs,
            inputs_count,
            core_address,
            core_fee_per_byte,
            pooling,
            fee_from_input_index,
            change_address,
            change_address_len,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn address_withdraw_funds(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    pooling: DashSDKPooling,
    fee_from_input_index: u16,
    change_address: *const u8,
    change_address_len: usize,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // SAFETY: catch_unwind is kept intentionally despite `panic = "abort"` in the release profile.
    // With panic=abort, catch_unwind is optimized away (zero cost). But keeping it:
    // 1. Acts as a safety net if the panic strategy is ever changed (e.g., for debugging)
    // 2. Documents the intent that panics must not cross this FFI boundary
    // 3. Follows defense-in-depth for FFI safety
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        dash_sdk_address_withdraw_funds_inner(
            sdk_handle,
            inputs,
            inputs_count,
            core_address,
            core_fee_per_byte,
            pooling,
            fee_from_input_index,
            evidence,
            || decode_change_address(change_address, change_address_len),
        )
    }));

    match result {
        Ok(result) => result,
        Err(panic_info) => {
            let panic_message = if let Some(s) = panic_info.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.downcast_ref::<String>() {
                s.clone()
            } else {
                "Unknown panic occurred during address withdrawal".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Panic during address withdrawal: {}", panic_message),
            ))
        }
    }
}

/// Withdraw credits from Platform addresses to a Core (L1) address, with a
/// change output that carries its amount.
///
/// Identical to [`dash_sdk_address_withdraw_funds`] except for the change:
/// `change_output` is null for no change, or points to one
/// [`DashSDKAddressTransferOutput`] naming the change address (its storage
/// bytes, of any address type) and the credits it receives. The withdrawal
/// sends to Core what the inputs give, less that change and the fees. The
/// address is decoded exactly, and an output with no address bytes is
/// refused rather than read as no change. The amount is the protocol's to
/// judge (at least its minimum output), and from protocol version 16 only a
/// P2PQKH or P2PQSH address may receive change.
///
/// # Safety
/// As [`dash_sdk_address_withdraw_funds`], and `change_output`, when
/// non-null, must point to one valid [`DashSDKAddressTransferOutput`] whose
/// address bytes are readable for their length for the duration of the
/// call.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_address_withdraw_funds_with_change_output(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    pooling: DashSDKPooling,
    fee_from_input_index: u16,
    change_output: *const DashSDKAddressTransferOutput,
) -> DashSDKResult {
    address_withdraw_funds_with_change_output(
        sdk_handle,
        inputs,
        inputs_count,
        core_address,
        core_fee_per_byte,
        pooling,
        fee_from_input_index,
        change_output,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_address_withdraw_funds_with_change_output`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_address_withdraw_funds_with_change_output`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_address_withdraw_funds_with_change_output_with_wait_result(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    pooling: DashSDKPooling,
    fee_from_input_index: u16,
    change_output: *const DashSDKAddressTransferOutput,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        address_withdraw_funds_with_change_output(
            sdk_handle,
            inputs,
            inputs_count,
            core_address,
            core_fee_per_byte,
            pooling,
            fee_from_input_index,
            change_output,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn address_withdraw_funds_with_change_output(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    pooling: DashSDKPooling,
    fee_from_input_index: u16,
    change_output: *const DashSDKAddressTransferOutput,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // catch_unwind as on `dash_sdk_address_withdraw_funds`.
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        dash_sdk_address_withdraw_funds_inner(
            sdk_handle,
            inputs,
            inputs_count,
            core_address,
            core_fee_per_byte,
            pooling,
            fee_from_input_index,
            evidence,
            || decode_change_output(change_output),
        )
    }));

    match result {
        Ok(result) => result,
        Err(panic_info) => {
            let panic_message = if let Some(s) = panic_info.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.downcast_ref::<String>() {
                s.clone()
            } else {
                "Unknown panic occurred during address withdrawal".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Panic during address withdrawal: {}", panic_message),
            ))
        }
    }
}

/// The change of [`dash_sdk_address_withdraw_funds`]: a null pointer or a
/// zero length is no change, and an address is paid zero credits. A
/// malformed address is refused with the message the export reports as
/// `InvalidParameter`.
///
/// # Safety
/// `change_address` must be null or point to `change_address_len` readable
/// bytes.
unsafe fn decode_change_address(
    change_address: *const u8,
    change_address_len: usize,
) -> Result<Option<(PlatformAddress, Credits)>, String> {
    if change_address.is_null() || change_address_len == 0 {
        return Ok(None);
    }
    let change_bytes = std::slice::from_raw_parts(change_address, change_address_len);
    // Exact: the change address is paid, so bytes past it are refused, not dropped.
    let address = PlatformAddress::from_bytes_exact(change_bytes)
        .map_err(|e| format!("Failed to parse change address: {}", e))?;
    // This entry point carries no amount, and zero is no "compute the
    // change" sentinel: the protocol refuses it as below the minimum output.
    Ok(Some((address, 0)))
}

/// The change of [`dash_sdk_address_withdraw_funds_with_change_output`]: a
/// null pointer is no change; an output is its address, decoded exactly, and
/// its amount. An output with no address bytes is refused, as is a malformed
/// address, with the message the export reports as `InvalidParameter`.
///
/// # Safety
/// `change_output` must be null or point to one valid
/// [`DashSDKAddressTransferOutput`] whose address bytes are readable for
/// their length.
unsafe fn decode_change_output(
    change_output: *const DashSDKAddressTransferOutput,
) -> Result<Option<(PlatformAddress, Credits)>, String> {
    let Some(output) = change_output.as_ref() else {
        return Ok(None);
    };
    if output.address.is_null() || output.address_len == 0 {
        return Err("Change output has null or empty address".to_string());
    }
    let change_bytes = std::slice::from_raw_parts(output.address, output.address_len);
    // Exact: the change address is paid, so bytes past it are refused, not dropped.
    let address = PlatformAddress::from_bytes_exact(change_bytes)
        .map_err(|e| format!("Failed to parse change address: {}", e))?;
    Ok(Some((address, output.amount)))
}

/// Body of the withdrawal exports; `decode_change` marshals the export's
/// change into the output the SDK takes, or gives the `InvalidParameter`
/// message refusing it.
#[allow(clippy::too_many_arguments)]
unsafe fn dash_sdk_address_withdraw_funds_inner(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    core_address: *const c_char,
    core_fee_per_byte: u32,
    pooling: DashSDKPooling,
    fee_from_input_index: u16,
    evidence: &mut WaitEvidence,
    decode_change: impl FnOnce() -> Result<Option<(PlatformAddress, Credits)>, String>,
) -> DashSDKResult {
    // Validate parameters
    if sdk_handle.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle is null".to_string(),
        ));
    }

    if inputs.is_null() || inputs_count == 0 {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Inputs array is null or empty".to_string(),
        ));
    }

    if core_address.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Core address is null".to_string(),
        ));
    }

    if (fee_from_input_index as usize) >= inputs_count {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            format!(
                "Fee input index {} is out of bounds (inputs count: {})",
                fee_from_input_index, inputs_count
            ),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);

    // Parse core address
    let core_address_str = match CStr::from_ptr(core_address).to_str() {
        Ok(s) => s,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Failed to parse core address C string: {}", e),
            ))
        }
    };

    let dash_address = match Address::<NetworkUnchecked>::from_str(core_address_str) {
        Ok(addr) => addr.assume_checked(),
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid Dash Core address '{}': {}", core_address_str, e),
            ))
        }
    };

    // Create CoreScript from the address
    let output_script = CoreScript::new(dash_address.script_pubkey());

    // Parse inputs and create signer (same as transfer)
    let mut input_map: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    let mut signer = AddressSigner::new();

    let inputs_slice = std::slice::from_raw_parts(inputs, inputs_count);
    for (i, input) in inputs_slice.iter().enumerate() {
        if input.address.is_null() || input.address_len == 0 {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Input {} has null or empty address", i),
            ));
        }

        if input.private_key.is_null() {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Input {} has null private key", i),
            ));
        }

        let address_bytes = std::slice::from_raw_parts(input.address, input.address_len);
        let address = match PlatformAddress::from_bytes_exact(address_bytes) {
            Ok(addr) => addr,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Failed to parse input address {}: {}", i, e),
                ))
            }
        };

        // Parse private key (32 bytes)
        let pk_bytes = &*input.private_key.cast::<[u8; 32]>();
        let private_key = match PrivateKey::from_byte_array(pk_bytes, Network::Testnet) {
            Ok(sk) => sk,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Failed to parse private key for input {}: {}", i, e),
                ))
            }
        };

        if let Err(e) = signer.add_key(&address, private_key) {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Input {}: {}", i, e),
            ));
        }
        input_map.insert(address, input.amount);
    }

    // Parse the optional change output
    let change_output = match decode_change() {
        Ok(change_output) => change_output,
        Err(message) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                message,
            ))
        }
    };

    // Create fee strategy: deduct from specified input
    let fee_strategy: AddressFundsFeeStrategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(
        fee_from_input_index,
    )];

    // 0 means the SDK's default withdrawal rate
    let core_fee = if core_fee_per_byte > 0 {
        core_fee_per_byte
    } else {
        DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE
    };

    // Execute the withdrawal
    let result: Result<DashSDKAddressInfoMap, FFIError> = wrapper.runtime.block_on(async {
        let address_infos = wrapper
            .sdk
            .withdraw_address_funds_with_wait_result(
                input_map,
                change_output,
                fee_strategy,
                core_fee,
                pooling.into(),
                output_script,
                &signer,
                None,
            )
            .await
            .map_err(FFIError::from)?;
        let address_infos = evidence.keep(address_infos);

        // Convert to FFI type (same as transfer)
        // The proof height matters to callers that PERSIST these absolutes (the
        // platform-wallet reconcile seam): it is the wait evidence's `metadata.height`.
        // This raw debug path only renders the proof entries.
        let entries: Vec<DashSDKAddressInfoEntry> = address_infos
            .iter()
            .map(|(address, info_opt)| {
                let address_bytes = address.to_bytes();
                let address_len = address_bytes.len();
                let address_ptr = Box::into_raw(address_bytes.into_boxed_slice()) as *mut u8;

                // Handle Option<AddressInfo>
                let (nonce, balance) = match info_opt {
                    Some(info) => (info.nonce, info.balance),
                    None => (u32::MAX, u64::MAX), // Sentinel values for not found
                };

                DashSDKAddressInfoEntry {
                    address: address_ptr,
                    address_len,
                    nonce,
                    balance,
                }
            })
            .collect();

        let entries_len = entries.len();
        let entries_ptr = if entries.is_empty() {
            std::ptr::null_mut()
        } else {
            let boxed = entries.into_boxed_slice();
            Box::into_raw(boxed) as *mut DashSDKAddressInfoEntry
        };

        Ok(DashSDKAddressInfoMap {
            entries: entries_ptr,
            count: entries_len,
        })
    });

    match result {
        Ok(map) => DashSDKResult::success_address_info_map(map),
        Err(e) => DashSDKResult::error(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::dash_sdk_error_free;
    use crate::test_utils::test_utils::{
        create_mock_sdk_handle_at_latest_version, destroy_mock_sdk_handle,
    };
    use std::ffi::CString;

    fn output(address: &[u8], amount: Credits) -> DashSDKAddressTransferOutput {
        DashSDKAddressTransferOutput {
            address: address.as_ptr(),
            address_len: address.len(),
            amount,
        }
    }

    /// The change output carries its amount to the SDK: a P2PQKH change
    /// decodes with the credits it was given, not with zero, and no output is
    /// no change.
    #[test]
    fn should_decode_a_change_output_with_its_amount() {
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]);
        let bytes = p2pqkh.to_bytes();
        let change = output(&bytes, 600_000);
        let decoded = unsafe { decode_change_output(&change) }.expect("a valid change output");
        assert_eq!(decoded, Some((p2pqkh, 600_000)));

        let none = unsafe { decode_change_output(std::ptr::null()) }.expect("no change");
        assert_eq!(none, None);
    }

    /// A present change output with no address bytes is refused, not read as
    /// no change; so is one whose bytes are no address.
    #[test]
    fn should_refuse_an_empty_or_malformed_change_output() {
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]).to_bytes();
        for (case, change) in [
            (
                "a null address",
                DashSDKAddressTransferOutput {
                    address: std::ptr::null(),
                    address_len: 0,
                    amount: 600_000,
                },
            ),
            (
                "a zero length",
                DashSDKAddressTransferOutput {
                    address: p2pqkh.as_ptr(),
                    address_len: 0,
                    amount: 600_000,
                },
            ),
            ("a short P2PQKH", output(&p2pqkh[..21], 600_000)),
        ] {
            let error = unsafe { decode_change_output(&change) }
                .expect_err(&format!("{case} must be refused"));
            let expected = if change.address_len == 0 {
                "Change output has null or empty address"
            } else {
                "Failed to parse change address"
            };
            assert!(error.starts_with(expected), "{case}: {error}");
        }
    }

    /// The fixed-width export has no amount to carry: its change address is
    /// still paid zero, the amount the protocol refuses.
    #[test]
    fn should_keep_paying_the_fixed_width_change_address_zero() {
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]);
        let bytes = p2pqkh.to_bytes();
        let decoded = unsafe { decode_change_address(bytes.as_ptr(), bytes.len()) }
            .expect("a valid change address");
        assert_eq!(decoded, Some((p2pqkh, 0)));
        let none = unsafe { decode_change_address(bytes.as_ptr(), 0) }.expect("no change");
        assert_eq!(none, None);
    }

    fn withdraw_with_change(
        change: *const DashSDKAddressTransferOutput,
    ) -> (DashSDKErrorCode, String) {
        let handle = create_mock_sdk_handle_at_latest_version();
        let input_address = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
        let private_key = [0x11u8; 32];
        let inputs = [DashSDKAddressTransferInput {
            address: input_address.as_ptr(),
            address_len: input_address.len(),
            amount: 10_000_000,
            nonce: 0,
            private_key: private_key.as_ptr(),
        }];
        let core_address = CString::new("yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt").expect("C string");
        let result = unsafe {
            dash_sdk_address_withdraw_funds_with_change_output(
                handle,
                inputs.as_ptr(),
                inputs.len(),
                core_address.as_ptr(),
                1,
                DashSDKPooling::Never,
                0,
                change,
            )
        };
        destroy_mock_sdk_handle(handle);
        assert!(
            !result.error.is_null(),
            "the mock SDK cannot complete a withdrawal"
        );
        let error = unsafe { &*result.error };
        let code = error.code;
        let message = unsafe { std::ffi::CStr::from_ptr(error.message) }
            .to_string_lossy()
            .into_owned();
        unsafe { dash_sdk_error_free(result.error) };
        (code, message)
    }

    /// Through the export: a P2PQKH change output passes the marshalling
    /// and the withdrawal goes on to fetch the inputs' nonces (which the mock
    /// SDK, holding no expectation, fails), while an empty one is refused at
    /// the boundary.
    #[test]
    fn should_take_a_change_output_through_the_export() {
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]).to_bytes();
        let change = output(&p2pqkh, 600_000);
        let (code, message) = withdraw_with_change(&change);
        assert_ne!(code, DashSDKErrorCode::InvalidParameter, "{message}");
        assert!(message.contains("GetAddressesInfosRequest"), "{message}");

        let empty = output(&[], 600_000);
        let (code, message) = withdraw_with_change(&empty);
        assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{message}");
        assert!(message.contains("null or empty address"), "{message}");
    }
}
