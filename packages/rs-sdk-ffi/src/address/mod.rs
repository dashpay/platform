//! Address operations (queries and state transitions)

pub mod queries;
pub mod transitions;

// Re-export query functions
pub use queries::*;

// Re-export transition functions
pub use transitions::*;

use crate::types::{FFINetwork, Network};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::dashcore::blockdata::script::Script;
use dash_sdk::dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dash_sdk::drive::grovedb::operations::proof::GroveDBProof;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{self, AssertUnwindSafe};

/// Encode a P2PKH script pubkey as a bech32m platform address string (DIP-18).
///
/// Takes a 25-byte P2PKH scriptPubKey (OP_DUP OP_HASH160 <20-byte-hash> OP_EQUALVERIFY OP_CHECKSIG)
/// and returns the bech32m-encoded platform address (e.g. "tdash1..." on testnet).
///
/// # Safety
/// - `script_pubkey` must point to `script_len` bytes
/// - Returns a DashSDKResult whose `data` field is a heap-allocated C string.
///   Free it with `dash_sdk_string_free`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_encode_platform_address(
    script_pubkey: *const u8,
    script_len: u32,
    network: FFINetwork,
) -> DashSDKResult {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        if script_pubkey.is_null() {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "script_pubkey is null".to_string(),
            ));
        }

        let script = std::slice::from_raw_parts(script_pubkey, script_len as usize);

        // Parse P2PKH script: 76 a9 14 <20-byte-hash> 88 ac
        if script.len() != 25
            || script[0] != 0x76
            || script[1] != 0xa9
            || script[2] != 0x14
            || script[23] != 0x88
            || script[24] != 0xac
        {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!(
                    "Invalid P2PKH scriptPubKey: expected 25 bytes (76 a9 14 ... 88 ac), got {} bytes",
                    script.len()
                ),
            ));
        }

        let hash: [u8; 20] = script[3..23]
            .try_into()
            .expect("slice is exactly 20 bytes after length check");
        let platform_addr = PlatformAddress::P2pkh(hash);

        let network: Network = network.into();
        let encoded = platform_addr.to_bech32m_string(network);

        match CString::new(encoded) {
            Ok(c_str) => DashSDKResult::success_string(c_str.into_raw()),
            Err(_) => DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                "Failed to create C string from encoded address".to_string(),
            )),
        }
    }));
    match result {
        Ok(result) => result,
        Err(panic_info) => {
            let panic_message = if let Some(s) = panic_info.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.downcast_ref::<String>() {
                s.clone()
            } else {
                "Unknown panic occurred".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!(
                    "Panic during dash_sdk_encode_platform_address: {}",
                    panic_message
                ),
            ))
        }
    }
}

/// Decode a bech32m platform address string (DIP-18) of any type into its storage form.
///
/// Parses `address` with `PlatformAddress::from_bech32m_string`, which owns every rule: the
/// `dash` or `tdash` HRP, the Bech32m checksum and padding, the type byte and the hash length
/// it implies (20 bytes for P2PKH and P2SH, 32 for P2PQKH and P2PQSH). Either HRP is
/// accepted, as that function does: there is no network check.
///
/// The result is the address as `PlatformAddress::to_bytes` writes it and the address
/// queries and transitions take it: the storage type byte (0x00 P2PKH, 0x01 P2SH, 0x02
/// P2PQKH, 0x03 P2PQSH) then the hash, 21 or 33 bytes. The storage type byte is not the
/// type byte of the bech32m payload.
///
/// # Returns
/// A `DashSDKResult` with `data_type = BinaryData` holding a `DashSDKBinaryData`; free it
/// with `dash_sdk_binary_data_free`, or the whole result with `dash_sdk_result_free`.
/// `InvalidParameter` for a null pointer, a string that is not UTF-8, or one that is not a
/// platform address, with Rust's reason in the message.
///
/// # Safety
/// - `address` must be null or a NUL-terminated C string valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_decode_platform_address(address: *const c_char) -> DashSDKResult {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        if address.is_null() {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "address is null".to_string(),
            ));
        }
        let text = match CStr::from_ptr(address).to_str() {
            Ok(text) => text,
            Err(_) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    "address is not UTF-8".to_string(),
                ));
            }
        };
        match PlatformAddress::from_bech32m_string(text) {
            Ok(platform_address) => DashSDKResult::success_binary(platform_address.to_bytes()),
            Err(e) => DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid platform address: {}", e),
            )),
        }
    }));
    match result {
        Ok(result) => result,
        Err(panic_info) => {
            let panic_message = if let Some(s) = panic_info.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.downcast_ref::<String>() {
                s.clone()
            } else {
                "Unknown panic occurred".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!(
                    "Panic during dash_sdk_decode_platform_address: {}",
                    panic_message
                ),
            ))
        }
    }
}

/// Convert a P2PKH scriptPubKey to the GroveDB storage key format for platform addresses.
///
/// Takes a 25-byte P2PKH scriptPubKey and returns 21-byte storage key
/// (0x00 type byte + 20-byte pubkey hash) used as the key in the platform
/// address funds tree.
///
/// # Safety
/// - `script_pubkey` must point to `script_len` bytes (expected 25 for P2PKH)
/// - `out_key` must point to a buffer of at least 21 bytes
/// - Returns true on success, false on error
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_script_to_platform_address_key(
    script_pubkey: *const u8,
    script_len: u32,
    out_key: *mut u8,
    out_key_len: *mut u32,
) -> bool {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        if script_pubkey.is_null() || out_key.is_null() || out_key_len.is_null() {
            return false;
        }

        let script_bytes = std::slice::from_raw_parts(script_pubkey, script_len as usize);
        let script = Script::from_bytes(script_bytes);

        // Read the caller-supplied capacity before writing
        let capacity = *out_key_len as usize;

        // Extract the pubkey hash from the P2PKH script
        if let Some(hash_bytes) = script.p2pkh_public_key_hash_bytes() {
            if hash_bytes.len() == 20 {
                let hash: [u8; 20] = hash_bytes
                    .try_into()
                    .expect("hash_bytes is exactly 20 bytes after length check");
                let platform_addr = PlatformAddress::P2pkh(hash);
                let storage_bytes = platform_addr.to_bytes();
                if storage_bytes.len() > capacity {
                    return false;
                }
                std::ptr::copy_nonoverlapping(storage_bytes.as_ptr(), out_key, storage_bytes.len());
                *out_key_len = storage_bytes.len() as u32;
                return true;
            }
        }

        false
    }));
    result.unwrap_or_default()
}

/// Format a raw GroveDB proof as a human-readable string.
///
/// Decodes the proof bytes and uses GroveDBProof's Display implementation
/// to produce a tree-structured visualization of the proof contents.
///
/// # Safety
/// - `proof_bytes` must point to `proof_len` bytes
/// - Returns a DashSDKResult whose `data` field is a heap-allocated C string.
///   Free it with `dash_sdk_string_free`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_format_grovedb_proof(
    proof_bytes: *const u8,
    proof_len: u32,
) -> DashSDKResult {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        if proof_bytes.is_null() || proof_len == 0 {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "proof_bytes is null or empty".to_string(),
            ));
        }

        let bytes = std::slice::from_raw_parts(proof_bytes, proof_len as usize);

        let config = PLATFORM_BINCODE_CONFIG.with_limit::<{ 256 * 1024 * 1024 }>();

        let grovedb_proof: GroveDBProof = match bincode::decode_from_slice_untrusted(bytes, config)
        {
            Ok((proof, _)) => proof,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Failed to decode GroveDB proof: {}", e),
                ));
            }
        };

        let formatted = format!("{}", grovedb_proof);

        match CString::new(formatted) {
            Ok(c_str) => DashSDKResult::success_string(c_str.into_raw()),
            Err(_) => DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                "Failed to create C string from formatted proof".to_string(),
            )),
        }
    }));
    match result {
        Ok(result) => result,
        Err(panic_info) => {
            let panic_message = if let Some(s) = panic_info.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.downcast_ref::<String>() {
                s.clone()
            } else {
                "Unknown panic occurred".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!(
                    "Panic during dash_sdk_format_grovedb_proof: {}",
                    panic_message
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{dash_sdk_result_free, DashSDKBinaryData, DashSDKResultDataType};

    /// The bytes of a successful decode, or the error's code and message; frees the result.
    fn decode(address: *const c_char) -> Result<Vec<u8>, (DashSDKErrorCode, String)> {
        unsafe {
            let mut result = dash_sdk_decode_platform_address(address);
            let outcome = if result.error.is_null() {
                assert_eq!(result.data_type, DashSDKResultDataType::BinaryData);
                let binary = &*(result.data as *const DashSDKBinaryData);
                Ok(std::slice::from_raw_parts(binary.data, binary.len).to_vec())
            } else {
                let error = &*result.error;
                Err((
                    error.code,
                    CStr::from_ptr(error.message).to_string_lossy().into_owned(),
                ))
            };
            dash_sdk_result_free(&mut result);
            outcome
        }
    }

    fn decode_text(address: &str) -> Result<Vec<u8>, (DashSDKErrorCode, String)> {
        let c_address = CString::new(address).expect("no NUL in the test strings");
        decode(c_address.as_ptr())
    }

    fn refusal(address: &str) -> String {
        match decode_text(address) {
            Ok(bytes) => panic!("{address:?} decoded to {bytes:?}"),
            Err((code, message)) => {
                assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{message}");
                message
            }
        }
    }

    #[test]
    fn should_decode_every_address_type_of_either_network_to_its_storage_form() {
        let addresses = [
            (PlatformAddress::P2pkh([0x11; 20]), 0x00, 21),
            (PlatformAddress::P2sh([0x22; 20]), 0x01, 21),
            (PlatformAddress::P2pqkh([0x33; 32]), 0x02, 33),
            (PlatformAddress::P2pqsh([0x44; 32]), 0x03, 33),
        ];
        for (address, storage_type, storage_len) in addresses {
            for network in [Network::Mainnet, Network::Testnet] {
                let text = address.to_bech32m_string(network);
                let bytes = decode_text(&text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
                assert_eq!(bytes, address.to_bytes(), "{text}");
                assert_eq!(bytes.len(), storage_len, "{text}");
                assert_eq!(bytes[0], storage_type, "{text}");
            }
        }
    }

    /// Mirrored by `PlatformAddressTextTests` (Swift) and `PlatformAddressTextBindingTest`
    /// (Kotlin), which decode the same strings through the export. Change them together.
    #[test]
    fn should_decode_the_strings_the_host_tests_pin() {
        let pinned = [
            (
                "tdash1kqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zy6dv7vl",
                PlatformAddress::P2pkh([0x11; 20]),
            ),
            (
                "tdash1sq3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg56x7tw",
                PlatformAddress::P2sh([0x22; 20]),
            ),
            (
                "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592q",
                PlatformAddress::P2pqkh([0x33; 32]),
            ),
            (
                "dash1mpzyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygqxksq8",
                PlatformAddress::P2pqsh([0x44; 32]),
            ),
        ];
        for (text, address) in pinned {
            assert_eq!(decode_text(text), Ok(address.to_bytes()), "{text}");
        }
    }

    #[test]
    fn should_refuse_a_bad_checksum() {
        let mut text = PlatformAddress::P2pqkh([0x33; 32]).to_bech32m_string(Network::Testnet);
        let last = text.pop().expect("a bech32m string is not empty");
        text.push(if last == 'q' { 'p' } else { 'q' });

        let message = refusal(&text);
        assert!(message.contains("checksum"), "{message}");
    }

    #[test]
    fn should_refuse_an_empty_string() {
        refusal("");
    }

    #[test]
    fn should_refuse_a_null_pointer() {
        let (code, message) = decode(std::ptr::null()).expect_err("null is no address");
        assert_eq!(code, DashSDKErrorCode::InvalidParameter);
        assert_eq!(message, "address is null");
    }

    #[test]
    fn should_refuse_a_string_of_another_chain() {
        // A valid Bech32m string (BIP-350 test vector) whose HRP is not a platform one.
        let message = refusal("bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0");
        assert!(message.contains("not a platform address"), "{message}");
    }
}
