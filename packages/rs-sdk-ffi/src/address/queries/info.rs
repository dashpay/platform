//! Address info query operations

use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::platform::Fetch;
use drive_proof_verifier::types::AddressInfo;
use std::panic::{self, AssertUnwindSafe};

use crate::sdk::SDKWrapper;
use crate::types::{DashSDKAddressInfo, SDKHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Fetch information about a Platform address including its nonce and balance.
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `address_bytes`: the address in storage form, as `PlatformAddress::to_bytes` writes it:
///   the type byte then the hash, 21 bytes for P2PKH or P2SH and 33 for P2PQKH or P2PQSH.
///   Any address type may be asked. The bytes are decoded with
///   `PlatformAddress::from_bytes_exact`, which refuses a malformed address.
/// - `address_len`: Length of address bytes
///
/// # Returns
/// DashSDKResult with data_type = AddressInfo containing address, nonce, and balance
/// (`u32::MAX` and `u64::MAX` for an address Platform does not hold). `InvalidParameter`
/// for a null handle or address, a zero length, or bytes that are not exactly one address.
///
/// # Safety
/// - `sdk_handle` and `address_bytes` must be valid, non-null pointers.
/// - `address_bytes` must point to a valid byte array of length `address_len` and remain valid for the duration of the call.
/// - On success, returns a DashSDKAddressInfo pointer inside `DashSDKResult`; caller must free it using `dash_sdk_address_info_free`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_address_fetch_info(
    sdk_handle: *const SDKHandle,
    address_bytes: *const u8,
    address_len: usize,
) -> DashSDKResult {
    // SAFETY: catch_unwind is kept intentionally despite `panic = "abort"` in the release profile.
    // With panic=abort, catch_unwind is optimized away (zero cost). But keeping it:
    // 1. Acts as a safety net if the panic strategy is ever changed (e.g., for debugging)
    // 2. Documents the intent that panics must not cross this FFI boundary
    // 3. Follows defense-in-depth for FFI safety
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        dash_sdk_address_fetch_info_inner(sdk_handle, address_bytes, address_len)
    }));

    match result {
        Ok(result) => result,
        Err(panic_info) => {
            let panic_message = if let Some(s) = panic_info.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.downcast_ref::<String>() {
                s.clone()
            } else {
                "Unknown panic occurred during address fetch".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Panic during address fetch: {}", panic_message),
            ))
        }
    }
}

unsafe fn dash_sdk_address_fetch_info_inner(
    sdk_handle: *const SDKHandle,
    address_bytes: *const u8,
    address_len: usize,
) -> DashSDKResult {
    if sdk_handle.is_null() || address_bytes.is_null() || address_len == 0 {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle, address bytes, or address length is invalid".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);

    // Convert address bytes to PlatformAddress. Nothing reads the bytes before they are
    // decoded, so bytes that are no address are refused without being formatted.
    let address_slice = std::slice::from_raw_parts(address_bytes, address_len);
    let address = match PlatformAddress::from_bytes_exact(address_slice) {
        Ok(addr) => addr,
        Err(e) => {
            tracing::error!(error = %e, address_len, "Failed to parse PlatformAddress");
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid address bytes (len={}): {}", address_len, e),
            ));
        }
    };
    // The decoded address is formatted only when debug logging is on.
    tracing::debug!(address = %address, "Attempting to fetch address info");

    // `try_block_on`, not `block_on`: a worker thread the OS will not create comes back as an
    // error instead of a panic, which aborts the host app on iOS.
    let result: Result<Option<AddressInfo>, FFIError> = wrapper
        .runtime
        .try_block_on(AddressInfo::fetch(&wrapper.sdk, address))
        .and_then(|answer| answer.map_err(FFIError::from));

    let (found_address, nonce, balance) = match result {
        Ok(Some(info)) => (info.address, info.nonce, info.balance),
        // Address not found - return with max values to indicate not found
        Ok(None) => (address, u32::MAX, u64::MAX),
        Err(e) => return DashSDKResult::error(e.into()),
    };
    let found_bytes = found_address.to_bytes();
    let found_len = found_bytes.len();
    DashSDKResult::success_address_info(DashSDKAddressInfo {
        address: Box::into_raw(found_bytes.into_boxed_slice()) as *mut u8,
        address_len: found_len,
        nonce,
        balance,
    })
}
