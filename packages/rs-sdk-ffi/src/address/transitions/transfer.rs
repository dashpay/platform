//! Address funds transfer state transition
//!
//! This module provides FFI functions to transfer funds between Platform addresses.

use crate::wait_result::{with_wait_result, WaitEvidence};
use dash_sdk::dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress,
};
use dash_sdk::dpp::dashcore::{Network, PrivateKey};
use dash_sdk::dpp::fee::Credits;
use dash_sdk::dpp::identity::signer::Signer;
use dash_sdk::dpp::platform_value::BinaryData;
use dash_sdk::dpp::ProtocolError;
use dash_sdk::platform::transition::transfer_address_funds::TransferAddressFundsWithWaitResult;
use std::collections::BTreeMap;
use std::os::raw::c_char;
use std::panic::{self, AssertUnwindSafe};

use crate::sdk::SDKWrapper;
use crate::signer::post_quantum_address_signing_not_supported;
use crate::types::{
    DashSDKAddressInfoEntry, DashSDKAddressInfoMap, DashSDKAddressTransferInput,
    DashSDKAddressTransferOutput, SDKHandle,
};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Simple address signer that holds private keys for addresses
///
/// It holds ECDSA keys only, so it refuses the post-quantum addresses, `P2pqkh` and `P2pqsh`.
/// No shipped signer signs for a `P2pqsh` address, so this FFI can send credits to one and cannot
/// sign a spend from one. It can broadcast a spend that was signed elsewhere
/// (`dash_sdk_transition_broadcast`).
#[derive(Debug, Default)]
pub struct AddressSigner {
    /// Maps address hash to private key
    keys: BTreeMap<[u8; 20], PrivateKey>,
}

impl AddressSigner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the private key of `address`. Refuses a `P2pqkh` or `P2pqsh`
    /// address: this signer holds ECDSA keys only.
    pub fn add_key(
        &mut self,
        address: &PlatformAddress,
        private_key: PrivateKey,
    ) -> Result<(), ProtocolError> {
        let hash = address_hash(address)?;
        self.keys.insert(*hash, private_key);
        Ok(())
    }
}

/// The 20-byte hash the keys are stored under, or an error for a `P2pqkh` or
/// `P2pqsh` address.
fn address_hash(address: &PlatformAddress) -> Result<&[u8; 20], ProtocolError> {
    match address {
        PlatformAddress::P2pkh(hash) => Ok(hash),
        PlatformAddress::P2sh(hash) => Ok(hash),
        PlatformAddress::P2pqkh(_) | PlatformAddress::P2pqsh(_) => {
            Err(post_quantum_address_signing_not_supported())
        }
    }
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for AddressSigner {
    async fn sign(&self, key: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        let hash = address_hash(key)?;

        let private_key = self.keys.get(hash).ok_or_else(|| {
            ProtocolError::Generic(format!(
                "No private key found for address hash {}",
                hex::encode(hash)
            ))
        })?;

        // Sign the data using dashcore signer
        let signature =
            dash_sdk::dpp::dashcore::signer::sign(data, private_key.inner.to_bytes().as_ref())
                .map_err(|e| ProtocolError::Generic(format!("Signing failed: {}", e)))?;

        Ok(BinaryData::new(signature.to_vec()))
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let hash = address_hash(key)?;

        let private_key = self.keys.get(hash).ok_or_else(|| {
            ProtocolError::Generic(format!(
                "No private key found for address hash {}",
                hex::encode(hash)
            ))
        })?;

        // Sign the data
        let signature =
            dash_sdk::dpp::dashcore::signer::sign(data, private_key.inner.to_bytes().as_ref())
                .map_err(|e| ProtocolError::Generic(format!("Signing failed: {}", e)))?;

        // Create P2PKH witness (most common for single key)
        Ok(AddressWitness::P2pkh {
            signature: BinaryData::new(signature.to_vec()),
        })
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        match address_hash(key) {
            Ok(hash) => self.keys.contains_key(hash),
            Err(_) => false,
        }
    }
}

/// Transfer funds between Platform addresses
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `inputs`: Array of input addresses with amounts and private keys
/// - `inputs_count`: Number of input entries
/// - `outputs`: Array of output addresses with amounts
/// - `outputs_count`: Number of output entries
/// - `fee_from_input_index`: Which input index to deduct fees from (0-based, max 65535)
///
/// # Returns
/// DashSDKResult with data_type = AddressInfoMap containing updated address balances
///
/// # Safety
/// - All pointers must be valid and non-null.
/// - Arrays must contain at least the specified count of elements.
/// - Private keys must be exactly 32 bytes.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_address_transfer_funds(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    outputs: *const DashSDKAddressTransferOutput,
    outputs_count: usize,
    fee_from_input_index: u16,
) -> DashSDKResult {
    address_transfer_funds(
        sdk_handle,
        inputs,
        inputs_count,
        outputs,
        outputs_count,
        fee_from_input_index,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_address_transfer_funds`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_address_transfer_funds`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_address_transfer_funds_with_wait_result(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    outputs: *const DashSDKAddressTransferOutput,
    outputs_count: usize,
    fee_from_input_index: u16,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        address_transfer_funds(
            sdk_handle,
            inputs,
            inputs_count,
            outputs,
            outputs_count,
            fee_from_input_index,
            evidence,
        )
    })
}

unsafe fn address_transfer_funds(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    outputs: *const DashSDKAddressTransferOutput,
    outputs_count: usize,
    fee_from_input_index: u16,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // SAFETY: catch_unwind is kept intentionally despite `panic = "abort"` in the release profile.
    // With panic=abort, catch_unwind is optimized away (zero cost). But keeping it:
    // 1. Acts as a safety net if the panic strategy is ever changed (e.g., for debugging)
    // 2. Documents the intent that panics must not cross this FFI boundary
    // 3. Follows defense-in-depth for FFI safety
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        dash_sdk_address_transfer_funds_inner(
            sdk_handle,
            inputs,
            inputs_count,
            outputs,
            outputs_count,
            fee_from_input_index,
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
                "Unknown panic occurred during address transfer".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Panic during address transfer: {}", panic_message),
            ))
        }
    }
}

unsafe fn dash_sdk_address_transfer_funds_inner(
    sdk_handle: *const SDKHandle,
    inputs: *const DashSDKAddressTransferInput,
    inputs_count: usize,
    outputs: *const DashSDKAddressTransferOutput,
    outputs_count: usize,
    fee_from_input_index: u16,
    evidence: &mut WaitEvidence,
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

    if outputs.is_null() || outputs_count == 0 {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Outputs array is null or empty".to_string(),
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

    // Parse inputs and create signer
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

    // Parse outputs
    let mut output_map: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    let outputs_slice = std::slice::from_raw_parts(outputs, outputs_count);
    for (i, output) in outputs_slice.iter().enumerate() {
        if output.address.is_null() || output.address_len == 0 {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Output {} has null or empty address", i),
            ));
        }

        let address_bytes = std::slice::from_raw_parts(output.address, output.address_len);
        // Exact: an output is an address to pay, so bytes past the address are refused rather
        // than dropped (which would pay another address than the one written).
        let address = match PlatformAddress::from_bytes_exact(address_bytes) {
            Ok(addr) => addr,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Failed to parse output address {}: {}", i, e),
                ))
            }
        };

        output_map.insert(address, output.amount);
    }

    // Create fee strategy: deduct from specified input
    let fee_strategy: AddressFundsFeeStrategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(
        fee_from_input_index,
    )];

    // Execute the transfer
    let result: Result<DashSDKAddressInfoMap, FFIError> = wrapper.runtime.block_on(async {
        let address_infos = wrapper
            .sdk
            .transfer_address_funds_with_wait_result(
                input_map,
                output_map,
                fee_strategy,
                &signer,
                None,
            )
            .await
            .map_err(FFIError::from)?;
        let address_infos = evidence.keep(address_infos);

        // Convert to FFI type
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

    fn private_key() -> PrivateKey {
        PrivateKey::from_byte_array(&[0x11; 32], Network::Testnet).expect("valid secret key")
    }

    #[test]
    fn should_refuse_the_key_of_a_post_quantum_address() {
        let mut signer = AddressSigner::new();
        for address in [
            PlatformAddress::P2pqkh([0x22; 32]),
            PlatformAddress::P2pqsh([0x23; 32]),
        ] {
            let error = signer
                .add_key(&address, private_key())
                .expect_err("a post-quantum address must be refused");
            assert!(error.to_string().contains("post-quantum"));
            assert!(!signer.can_sign_with(&address));
        }
    }

    #[tokio::test]
    async fn should_refuse_to_sign_for_a_post_quantum_address_and_still_sign_p2pkh() {
        let mut signer = AddressSigner::new();
        let p2pkh = PlatformAddress::P2pkh([0x33; 20]);
        signer
            .add_key(&p2pkh, private_key())
            .expect("a P2pkh key is accepted");
        assert!(signer.can_sign_with(&p2pkh));
        let witness = signer
            .sign_create_witness(&p2pkh, b"data")
            .await
            .expect("P2pkh signs");
        assert!(matches!(witness, AddressWitness::P2pkh { .. }));

        for address in [
            PlatformAddress::P2pqkh([0x33; 32]),
            PlatformAddress::P2pqsh([0x34; 32]),
        ] {
            let error = signer
                .sign_create_witness(&address, b"data")
                .await
                .expect_err("a post-quantum address must be refused");
            assert!(error.to_string().contains("post-quantum"));
        }
    }
}
