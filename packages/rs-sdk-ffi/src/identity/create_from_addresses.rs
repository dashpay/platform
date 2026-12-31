//! Identity creation from addresses operations

use crate::wait_result::{with_wait_result, WaitEvidence};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::dashcore::{Network, PrivateKey};
use dash_sdk::dpp::fee::Credits;
use dash_sdk::dpp::identity::Identity;
use dash_sdk::dpp::prelude::AddressNonce;
use dash_sdk::platform::transition::checked_identity_create::CheckedIdentityCreate;
use std::collections::BTreeMap;
use std::os::raw::c_char;
use std::panic::{self, AssertUnwindSafe};

use crate::address::transitions::AddressSigner;
use crate::identity::helpers::convert_put_settings;
use crate::sdk::SDKWrapper;
use crate::types::{
    DashSDKAddressInfoEntry, DashSDKAddressInfoMap, DashSDKAddressTransferInput,
    DashSDKAddressTransferOutput, DashSDKPutSettings, DashSDKResultDataType, IdentityHandle,
    SDKHandle,
};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Result for identity creation from addresses
#[repr(C)]
pub struct DashSDKIdentityCreateFromAddressesResult {
    /// Created identity handle (must be freed separately)
    pub identity_handle: *mut IdentityHandle,
    /// Address info map
    pub address_info_map: DashSDKAddressInfoMap,
}

/// Create an identity funded by Platform addresses
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `identity_handle`: Identity to create (must be prepared with public keys)
/// - `inputs`: Array of input addresses with amounts, nonces, and private keys
/// - `inputs_count`: Number of input entries
/// - `output`: Optional output address with amount (for change)
/// - `identity_signer_handle`: Cryptographic signer for identity
/// - `put_settings`: Optional settings for the operation (can be null for defaults)
///
/// # Returns
/// DashSDKResult with custom data type containing created identity handle and address infos
///
/// # Errors
/// `IdentityCreateKeysRefused` when Platform at the protocol version the network proves would
/// refuse the identity's keys: checked before anything is signed or sent, so the input
/// addresses are untouched.
///
/// # Safety
/// - All pointers must be valid and non-null (except put_settings and output which can be null).
/// - Arrays must contain at least the specified count of elements.
/// - Private keys must be exactly 32 bytes.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_create_from_addresses(
    sdk_handle: *const SDKHandle,
    identity_handle: *const IdentityHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    output: *const DashSDKAddressTransferOutput,
    identity_signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
) -> DashSDKResult {
    identity_create_from_addresses(
        sdk_handle,
        identity_handle,
        inputs,
        inputs_count,
        output,
        identity_signer_handle,
        put_settings,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_identity_create_from_addresses`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// For a create, the evidence's `state_before_block` shows the keys the create names as
/// absent before its block (`verified_entries`), not a whole identity.
///
/// # Safety
/// - As for [`dash_sdk_identity_create_from_addresses`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_create_from_addresses_with_wait_result(
    sdk_handle: *const SDKHandle,
    identity_handle: *const IdentityHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    output: *const DashSDKAddressTransferOutput,
    identity_signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        identity_create_from_addresses(
            sdk_handle,
            identity_handle,
            inputs,
            inputs_count,
            output,
            identity_signer_handle,
            put_settings,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn identity_create_from_addresses(
    sdk_handle: *const SDKHandle,
    identity_handle: *const IdentityHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    output: *const DashSDKAddressTransferOutput,
    identity_signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // SAFETY: catch_unwind is kept intentionally despite `panic = "abort"` in the release profile.
    // With panic=abort, catch_unwind is optimized away (zero cost). But keeping it:
    // 1. Acts as a safety net if the panic strategy is ever changed (e.g., for debugging)
    // 2. Documents the intent that panics must not cross this FFI boundary
    // 3. Follows defense-in-depth for FFI safety
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        dash_sdk_identity_create_from_addresses_inner(
            sdk_handle,
            identity_handle,
            inputs,
            inputs_count,
            output,
            identity_signer_handle,
            put_settings,
            evidence,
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
                "Unknown panic occurred during identity creation from addresses".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!(
                    "Panic during identity creation from addresses: {}",
                    panic_message
                ),
            ))
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn dash_sdk_identity_create_from_addresses_inner(
    sdk_handle: *const SDKHandle,
    identity_handle: *const IdentityHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    output: *const DashSDKAddressTransferOutput,
    identity_signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // Validate parameters
    if sdk_handle.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle is null".to_string(),
        ));
    }

    if identity_handle.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Identity handle is null".to_string(),
        ));
    }

    if inputs.is_null() || inputs_count == 0 {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Inputs array is null or empty".to_string(),
        ));
    }

    if identity_signer_handle.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Identity signer handle is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let identity = &*(identity_handle as *const Identity);
    let identity_signer = &*(identity_signer_handle as *const crate::signer::VTableSigner);

    // Parse inputs and create address signer (same as address transfer)
    let mut input_map: BTreeMap<PlatformAddress, (AddressNonce, Credits)> = BTreeMap::new();
    let mut address_signer = AddressSigner::new();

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

        if let Err(e) = address_signer.add_key(&address, private_key) {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Input {}: {}", i, e),
            ));
        }
        // Use nonce from input, or fetch if 0
        let nonce = if input.nonce == 0 {
            // For now, we'll require nonce to be provided
            // In a full implementation, we'd fetch it here
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!(
                    "Input {} requires non-zero nonce (auto-fetch not yet implemented)",
                    i
                ),
            ));
        } else {
            AddressNonce::from(input.nonce)
        };
        input_map.insert(address, (nonce, input.amount));
    }

    // Parse optional output
    let output_option = if output.is_null() {
        None
    } else {
        let out = &*output;
        if out.address.is_null() || out.address_len == 0 {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "Output address is null or empty".to_string(),
            ));
        }

        let address_bytes = std::slice::from_raw_parts(out.address, out.address_len);
        // Exact: the output is paid, so bytes past the address are refused, not dropped.
        let address = match PlatformAddress::from_bytes_exact(address_bytes) {
            Ok(addr) => addr,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Failed to parse output address: {}", e),
                ))
            }
        };

        Some((address, out.amount))
    };

    // Convert settings
    let settings = convert_put_settings(put_settings);

    // Execute the creation
    let result: Result<DashSDKIdentityCreateFromAddressesResult, FFIError> =
        wrapper.runtime.block_on(async {
            // Refuse keys Platform would refuse before the input addresses pay for them
            let checked = CheckedIdentityCreate::check_now(&wrapper.sdk, identity)
                .await
                .map_err(FFIError::IdentityCreateKeysRefused)?;
            let waited = checked
                .put_with_address_funding_with_wait_result(
                    input_map,
                    output_option,
                    identity_signer,
                    &address_signer,
                    settings,
                )
                .await
                .map_err(FFIError::from)?;

            // The proof height is the evidence's `metadata.height`.
            let (created_identity, address_infos) = evidence.keep(waited);

            // Convert address infos to FFI type
            let entries: Vec<DashSDKAddressInfoEntry> = address_infos
                .iter()
                .map(|(address, info_opt)| {
                    let address_bytes = address.to_bytes().into_boxed_slice();
                    let address_len = address_bytes.len();
                    let address_ptr = Box::into_raw(address_bytes) as *mut u8;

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

            // Box the created identity to create a handle
            let identity_handle = Box::into_raw(Box::new(created_identity)) as *mut IdentityHandle;

            Ok(DashSDKIdentityCreateFromAddressesResult {
                identity_handle,
                address_info_map: DashSDKAddressInfoMap {
                    entries: entries_ptr,
                    count: entries_len,
                },
            })
        });

    match result {
        Ok(create_result) => {
            let boxed = Box::new(create_result);
            DashSDKResult {
                data_type: DashSDKResultDataType::IdentityCreateFromAddressesResult,
                data: Box::into_raw(boxed) as *mut std::os::raw::c_void,
                error: std::ptr::null_mut(),
            }
        }
        Err(e) => DashSDKResult::error(e.into()),
    }
}

/// Free the result from identity creation from addresses
///
/// # Safety
/// - `result` must be a valid pointer returned by `dash_sdk_identity_create_from_addresses` and not previously freed.
/// - The identity handle inside the result must be freed separately using `dash_sdk_identity_destroy`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_create_from_addresses_result_free(
    result: *mut DashSDKIdentityCreateFromAddressesResult,
) {
    if !result.is_null() {
        let result = Box::from_raw(result);
        // Free the address info map entries inline — do NOT call
        // dash_sdk_address_info_map_free here because that calls Box::from_raw
        // on the map pointer, but the map is an embedded field (not a separate
        // heap allocation), which would cause a double-free / heap corruption.
        crate::types::free_address_info_map_entries(&result.address_info_map);
        // Note: identity_handle must be freed separately by the caller using dash_sdk_identity_destroy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::dash_sdk_error_free;
    use crate::signer::VTableSigner;
    use crate::test_utils::test_utils::{
        create_counting_signer, create_identity_with_a_hash160_key,
        create_identity_with_classical_master_key, create_mock_sdk_handle_on_network,
        destroy_mock_sdk_handle,
    };
    use crate::types::SignerHandle;
    use std::ffi::CStr;
    use std::sync::atomic::Ordering;

    /// Creates `identity` from one P2PKH input on a network at `network_version`, and
    /// returns the error code and message, freeing the error, and how many signatures the
    /// identity's signer was asked for.
    fn create_on_network(
        network_version: u32,
        identity: &Identity,
    ) -> (DashSDKErrorCode, u32, String, usize) {
        let sdk = create_mock_sdk_handle_on_network(network_version);
        let (signer, signed) = create_counting_signer();
        let address = PlatformAddress::P2pkh([7; 20]).to_bytes();
        let private_key = [1u8; 32];
        let input = DashSDKAddressTransferInput {
            address: address.as_ptr(),
            address_len: address.len(),
            amount: 1_000_000,
            nonce: 1,
            private_key: private_key.as_ptr(),
        };
        let result = unsafe {
            dash_sdk_identity_create_from_addresses(
                sdk,
                identity as *const Identity as *const IdentityHandle,
                &input,
                1,
                std::ptr::null(),
                &*signer as *const VTableSigner as *const SignerHandle,
                std::ptr::null(),
            )
        };
        assert!(result.data.is_null(), "the mock SDK accepts no create");
        let outcome = unsafe {
            let error = &*result.error;
            let outcome = (
                error.code,
                error.consensus_code,
                CStr::from_ptr(error.message).to_string_lossy().into_owned(),
            );
            dash_sdk_error_free(result.error);
            outcome
        };
        drop(signer);
        destroy_mock_sdk_handle(sdk);
        (
            outcome.0,
            outcome.1,
            outcome.2,
            signed.load(Ordering::SeqCst),
        )
    }

    /// From protocol version 16 Platform refuses a new ECDSA_HASH160 key and charges the
    /// input addresses for it: the create refuses it first, before it signs anything, with a
    /// code no sent transition gives. While the network runs 15 the same keys go on to the
    /// put, which signs the master key. A secp256k1 master key by itself is still taken at 16.
    #[test]
    fn should_refuse_a_hash160_key_before_signing_only_from_16() {
        let (code, consensus_code, message, signed) =
            create_on_network(16, &create_identity_with_a_hash160_key());
        assert_eq!(
            code,
            DashSDKErrorCode::IdentityCreateKeysRefused,
            "{message}"
        );
        assert_eq!(consensus_code, 0, "{message}");
        assert!(
            message.contains("refused before anything was sent"),
            "{message}"
        );
        assert_eq!(signed, 0, "nothing was signed");

        for (network, identity) in [
            (15, create_identity_with_a_hash160_key()),
            (15, create_identity_with_classical_master_key()),
            (16, create_identity_with_classical_master_key()),
        ] {
            let (code, _, message, signed) = create_on_network(network, &identity);
            assert_ne!(
                code,
                DashSDKErrorCode::IdentityCreateKeysRefused,
                "at {network}: {message}"
            );
            assert_eq!(signed, 1, "at {network}: the put signed the master key");
        }
    }
}
