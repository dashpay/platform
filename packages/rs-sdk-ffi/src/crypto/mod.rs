//! Cryptographic utilities for key validation

use crate::types::{FFINetwork, Network};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult};
use dash_sdk::dpp::identity::KeyType;
use dash_sdk::dpp::util::{ml_dsa_65, ml_kem, slh_dsa_sha2_128s};
use simple_signer::private_key_from_text;
use std::ffi::{c_char, CStr};
use zeroize::Zeroizing;

/// Validate that a private key corresponds to a public key.
///
/// For `ML_KEM_768` and `ML_KEM_1024` the private key is the 64-byte FIPS 203 seed, read by
/// `dpp::util::ml_kem::seed_from_private_key`, and the public key it is compared with is the
/// encapsulation key `dpp::util::ml_kem::encapsulation_key_from_seed` derives from it. For
/// every other key type the private key is 32 bytes and the public key is derived by DPP's
/// `KeyType::public_key_data_from_private_key_data`.
///
/// Returns the string "true" when the derived public key equals `public_key_hex` and "false"
/// otherwise. A private key of the wrong size for its key type is an `InvalidParameter` error.
///
/// # Safety
/// - `private_key_hex` and `public_key_hex` must be valid, non-null pointers to NUL-terminated C strings that
///   remain valid for the duration of the call.
/// - `key_type` and `network` are passed by value; no references are retained.
/// - On success, the returned `DashSDKResult` contains a heap-allocated C string pointer which must be freed using
///   the SDK's free routine. It may also return no data (null pointer) to indicate success without payload.
/// - Passing invalid or dangling pointers results in undefined behavior.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_validate_private_key_for_public_key(
    private_key_hex: *const c_char,
    public_key_hex: *const c_char,
    key_type: u8,
    network: FFINetwork,
) -> DashSDKResult {
    if private_key_hex.is_null() || public_key_hex.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Private key or public key is null".to_string(),
        ));
    }

    let private_key_str = match CStr::from_ptr(private_key_hex).to_str() {
        Ok(s) => s,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid private key string: {}", e),
            ))
        }
    };

    let public_key_str = match CStr::from_ptr(public_key_hex).to_str() {
        Ok(s) => s,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid public key string: {}", e),
            ))
        }
    };

    // Decode private key hex
    let private_key_bytes = match hex::decode(private_key_str) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid private key hex: {}", e),
            ))
        }
    };

    // Parse key type: it decides what size the private key must have
    let key_type = match KeyType::try_from(key_type) {
        Ok(kt) => kt,
        Err(_) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid key type: {}", key_type),
            ))
        }
    };

    let derived_public_key_data = if let Some(parameter_set) = key_type.ml_kem_parameter_set() {
        // An ML-KEM private key is the 64-byte seed its key pair expands into
        let seed = match ml_kem::seed_from_private_key(&private_key_bytes) {
            Ok(seed) => seed,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!(
                        "Private key of an ML-KEM key type must be exactly the {}-byte seed: {}",
                        ml_kem::SEED_SIZE,
                        e
                    ),
                ))
            }
        };
        ml_kem::encapsulation_key_from_seed(parameter_set, seed)
    } else {
        if private_key_bytes.len() != 32 {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "Private key must be exactly 32 bytes".to_string(),
            ));
        }

        let mut key_array = Zeroizing::new([0u8; 32]);
        key_array.copy_from_slice(&private_key_bytes);

        let network: Network = network.into();

        // Use DPP's public_key_data_from_private_key_data to derive the public key
        match key_type.public_key_data_from_private_key_data(&key_array, network) {
            Ok(data) => data,
            Err(e) => {
                return DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::CryptoError,
                    format!("Failed to derive public key: {}", e),
                ))
            }
        }
    };

    // Decode the expected public key
    let expected_public_key_bytes = match hex::decode(public_key_str) {
        Ok(bytes) => bytes,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid public key hex: {}", e),
            ))
        }
    };

    // Compare
    let is_valid = derived_public_key_data == expected_public_key_bytes;

    // Return boolean as a string
    let result_str = if is_valid { "true" } else { "false" };
    match std::ffi::CString::new(result_str) {
        Ok(c_str) => DashSDKResult::success_string(c_str.into_raw()),
        Err(e) => DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InternalError,
            format!("Failed to create result string: {}", e),
        )),
    }
}

/// The size in bytes of an `SLH_DSA_SHA2_128S` private key: the seed the key pair is
/// generated from.
///
/// This is `dpp::util::slh_dsa_sha2_128s::SEED_SIZE`, the size dpp's
/// `slh_dsa_sha2_128s::seed_from_private_key` itself checks a private key against, so a
/// Swift caller can size or check a key without keeping its own copy of the rule.
///
/// # Safety
/// Takes no arguments and touches no pointers, so it is always safe to call. Declared
/// `unsafe extern "C"` for a uniform FFI surface with its siblings in this module.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_slh_dsa_sha2_128s_private_key_size() -> usize {
    slh_dsa_sha2_128s::SEED_SIZE
}

/// The size in bytes of the private key of an `ML_DSA_65_HASH256` key: the seed the ML-DSA-65
/// key pair is expanded from, whose public key the key's data is the hash of.
///
/// This is `dpp::util::ml_dsa_65::SEED_SIZE`, the size dpp's `ml_dsa_65::seed_from_private_key`
/// itself checks a private key against, so a Swift caller can size or check a key without
/// keeping its own copy of the rule.
///
/// # Safety
/// Takes no arguments and touches no pointers, so it is always safe to call. Declared
/// `unsafe extern "C"` for a uniform FFI surface with its siblings in this module.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_ml_dsa_65_hash256_private_key_size() -> usize {
    ml_dsa_65::SEED_SIZE
}

/// Convert private key to WIF format
///
/// # Safety
/// - `private_key_hex` must be a valid, non-null pointer to a NUL-terminated C string representing a 32-byte hex key
///   and remain valid for the duration of the call.
/// - `is_testnet` is passed by value.
/// - On success, the returned `DashSDKResult` contains a heap-allocated C string pointer which must be freed using
///   the SDK's free routine.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_private_key_to_wif(
    private_key_hex: *const c_char,
    network: FFINetwork,
) -> DashSDKResult {
    if private_key_hex.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Private key is null".to_string(),
        ));
    }

    let private_key_str = match CStr::from_ptr(private_key_hex).to_str() {
        Ok(s) => s,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid private key string: {}", e),
            ))
        }
    };

    // Decode private key hex
    let private_key_bytes = match hex::decode(private_key_str) {
        Ok(bytes) if bytes.len() == 32 => bytes,
        Ok(_) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "Private key must be exactly 32 bytes".to_string(),
            ))
        }
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid private key hex: {}", e),
            ))
        }
    };

    let network: Network = network.into();

    let mut key_array = Zeroizing::new([0u8; 32]);
    key_array.copy_from_slice(&private_key_bytes);
    match dash_sdk::dpp::dashcore::PrivateKey::from_byte_array(&key_array, network) {
        Ok(private_key) => {
            let wif = private_key.to_wif();
            match std::ffi::CString::new(wif) {
                Ok(c_str) => DashSDKResult::success_string(c_str.into_raw()),
                Err(e) => DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InternalError,
                    format!("Failed to create result string: {}", e),
                )),
            }
        }
        Err(e) => DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::CryptoError,
            format!("Failed to create private key: {}", e),
        )),
    }
}

/// Get public key data from private key data
///
/// # Safety
/// - `private_key_hex` must be a valid, non-null pointer to a NUL-terminated C string representing a 32-byte hex key
///   and remain valid for the duration of the call.
/// - `key_type` and `network` are passed by value; no references are retained.
/// - On success, the returned `DashSDKResult` contains a heap-allocated C string pointer which must be freed using
///   the SDK's free routine.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_public_key_data_from_private_key_data(
    private_key_hex: *const c_char,
    key_type: u8,
    network: FFINetwork,
) -> DashSDKResult {
    if private_key_hex.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Private key is null".to_string(),
        ));
    }

    let private_key_str = match CStr::from_ptr(private_key_hex).to_str() {
        Ok(s) => s,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid private key string: {}", e),
            ))
        }
    };

    // Decode private key hex
    let private_key_bytes = match hex::decode(private_key_str) {
        Ok(bytes) if bytes.len() == 32 => bytes,
        Ok(_) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "Private key must be exactly 32 bytes".to_string(),
            ))
        }
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid private key hex: {}", e),
            ))
        }
    };

    let mut key_array = Zeroizing::new([0u8; 32]);
    key_array.copy_from_slice(&private_key_bytes);

    // Parse key type
    let key_type = match KeyType::try_from(key_type) {
        Ok(kt) => kt,
        Err(_) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid key type: {}", key_type),
            ))
        }
    };

    let network: Network = network.into();

    // Use DPP's public_key_data_from_private_key_data to derive the public key
    match key_type.public_key_data_from_private_key_data(&key_array, network) {
        Ok(data) => {
            let hex_string = hex::encode(&data);
            match std::ffi::CString::new(hex_string) {
                Ok(c_str) => DashSDKResult::success_string(c_str.into_raw()),
                Err(e) => DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::InternalError,
                    format!("Failed to create result string: {}", e),
                )),
            }
        }
        Err(e) => DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::CryptoError,
            format!("Failed to derive public key: {}", e),
        )),
    }
}

/// Reads a secp256k1 private key typed by a person, as 64 hex characters or in WIF, and
/// writes its 32 secret bytes to `out_private_key`.
///
/// The text is read by `simple_signer::private_key_from_text`, which owns the rules for
/// which forms are accepted.
///
/// # Parameters
/// * `text` - The key as typed, a NUL-terminated string.
/// * `out_private_key` - Pointer to 32 writable bytes that receive the secret. They need not
///   be initialized.
///
/// # Returns
/// No data on success, with the secret written. `InvalidParameter` for a null pointer or
/// text the library refuses, with the library's reason as the message (it never contains
/// the text); nothing is written then.
///
/// # Safety
/// `text` must be null or a valid NUL-terminated string, and `out_private_key` null or point
/// to 32 writable bytes, for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_private_key_bytes_from_text(
    text: *const c_char,
    out_private_key: *mut u8,
) -> DashSDKResult {
    let invalid = |message: String| {
        DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            message,
        ))
    };
    if text.is_null() || out_private_key.is_null() {
        return invalid("text or out_private_key is null".to_string());
    }
    let text = match CStr::from_ptr(text).to_str() {
        Ok(text) => text,
        Err(e) => return invalid(format!("Invalid private key string: {}", e)),
    };
    let secret = match private_key_from_text(text) {
        Ok(secret) => secret,
        Err(e) => return invalid(e.to_string()),
    };

    // A raw copy: the caller's buffer may be uninitialized, so no `&mut [u8]` is formed over it.
    std::ptr::copy_nonoverlapping(secret.as_ptr(), out_private_key, 32);
    DashSDKResult::success(std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dash_sdk_error_free, dash_sdk_string_free};
    use dash_sdk::dpp::dashcore::PrivateKey;
    use simple_signer::PrivateKeyTextError;
    use std::ffi::CString;
    use std::mem::MaybeUninit;

    /// The secret written for `text`, or the error code and message; the error is freed.
    fn read(text: &str) -> Result<[u8; 32], (DashSDKErrorCode, String)> {
        let text = CString::new(text).expect("no NUL");
        let mut out = [0xEEu8; 32];
        unsafe {
            let result = dash_sdk_private_key_bytes_from_text(text.as_ptr(), out.as_mut_ptr());
            assert!(result.data.is_null());
            if result.error.is_null() {
                return Ok(out);
            }
            let code = (*result.error).code;
            let message = CStr::from_ptr((*result.error).message)
                .to_string_lossy()
                .into_owned();
            dash_sdk_error_free(result.error);
            assert_eq!(out, [0xEEu8; 32], "nothing is written on a refusal");
            Err((code, message))
        }
    }

    /// The verdict of `dash_sdk_validate_private_key_for_public_key` ("true" or "false"), or
    /// the error code and message; the result string or the error is freed.
    fn validate(
        private_key: &[u8],
        public_key: &[u8],
        key_type: KeyType,
    ) -> Result<String, (DashSDKErrorCode, String)> {
        let private_key = CString::new(hex::encode(private_key)).expect("no NUL");
        let public_key = CString::new(hex::encode(public_key)).expect("no NUL");
        unsafe {
            let result = dash_sdk_validate_private_key_for_public_key(
                private_key.as_ptr(),
                public_key.as_ptr(),
                key_type as u8,
                FFINetwork::Testnet,
            );
            if result.error.is_null() {
                assert!(!result.data.is_null());
                let verdict = CStr::from_ptr(result.data as *const c_char)
                    .to_string_lossy()
                    .into_owned();
                dash_sdk_string_free(result.data as *mut c_char);
                return Ok(verdict);
            }
            assert!(result.data.is_null());
            let code = (*result.error).code;
            let message = CStr::from_ptr((*result.error).message)
                .to_string_lossy()
                .into_owned();
            dash_sdk_error_free(result.error);
            Err((code, message))
        }
    }

    const ML_KEM_KEY_TYPES: [KeyType; 2] = [KeyType::ML_KEM_768, KeyType::ML_KEM_1024];
    const SEED: [u8; ml_kem::SEED_SIZE] = [7; ml_kem::SEED_SIZE];

    /// The encapsulation key `SEED` expands into for `key_type`.
    fn encapsulation_key(key_type: KeyType) -> Vec<u8> {
        let parameter_set = key_type
            .ml_kem_parameter_set()
            .expect("expected an ML-KEM key type");
        ml_kem::encapsulation_key_from_seed(parameter_set, &SEED)
    }

    #[test]
    fn should_accept_the_ml_kem_seed_its_encapsulation_key_expands_from() {
        for key_type in ML_KEM_KEY_TYPES {
            assert_eq!(
                validate(&SEED, &encapsulation_key(key_type), key_type),
                Ok("true".to_string()),
                "{key_type}"
            );
        }
    }

    #[test]
    fn should_not_match_another_ml_kem_seed() {
        for key_type in ML_KEM_KEY_TYPES {
            assert_eq!(
                validate(
                    &[8; ml_kem::SEED_SIZE],
                    &encapsulation_key(key_type),
                    key_type
                ),
                Ok("false".to_string()),
                "{key_type}"
            );
        }
    }

    #[test]
    fn should_refuse_an_ml_kem_private_key_that_is_not_64_bytes() {
        for key_type in ML_KEM_KEY_TYPES {
            for size in [32, 63, 65] {
                let (code, message) =
                    validate(&vec![7; size], &encapsulation_key(key_type), key_type)
                        .expect_err("expected a size error");
                assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{key_type}");
                assert!(message.contains("64-byte"), "{key_type}: {message}");
            }
        }
    }

    /// The seed is the same size for both parameter sets, so it is read and expanded under the
    /// key type given; the encapsulation key of the other parameter set has another size and
    /// so never equals the derived one. The verdict is "false", not an error: the public key is
    /// only compared, never checked as an encapsulation key.
    #[test]
    fn should_not_match_the_encapsulation_key_of_the_other_parameter_set() {
        assert_eq!(
            validate(
                &SEED,
                &encapsulation_key(KeyType::ML_KEM_1024),
                KeyType::ML_KEM_768
            ),
            Ok("false".to_string())
        );
        assert_eq!(
            validate(
                &SEED,
                &encapsulation_key(KeyType::ML_KEM_768),
                KeyType::ML_KEM_1024
            ),
            Ok("false".to_string())
        );
    }

    #[test]
    fn should_keep_validating_a_32_byte_ecdsa_key_as_before() {
        let secret = [2u8; 32];
        let public_key = KeyType::ECDSA_SECP256K1
            .public_key_data_from_private_key_data(&secret, Network::Testnet)
            .expect("a public key");
        assert_eq!(
            validate(&secret, &public_key, KeyType::ECDSA_SECP256K1),
            Ok("true".to_string())
        );
        assert_eq!(
            validate(&[3u8; 32], &public_key, KeyType::ECDSA_SECP256K1),
            Ok("false".to_string())
        );
        assert_eq!(
            validate(&[2u8; 64], &public_key, KeyType::ECDSA_SECP256K1),
            Err((
                DashSDKErrorCode::InvalidParameter,
                "Private key must be exactly 32 bytes".to_string()
            ))
        );
    }

    #[test]
    fn should_refuse_an_uncompressed_wif_with_the_library_reason() {
        let mut private_key =
            PrivateKey::from_byte_array(&[2u8; 32], Network::Testnet).expect("a secret key");
        private_key.compressed = false;
        assert_eq!(
            read(&private_key.to_wif()),
            Err((
                DashSDKErrorCode::InvalidParameter,
                PrivateKeyTextError::UncompressedWif.to_string()
            ))
        );
    }

    #[test]
    fn should_write_the_secret_into_an_uninitialized_buffer() {
        let secret = [2u8; 32];
        let text = CString::new(hex::encode(secret)).expect("no NUL");
        let mut out = MaybeUninit::<[u8; 32]>::uninit();
        let out = unsafe {
            let result =
                dash_sdk_private_key_bytes_from_text(text.as_ptr(), out.as_mut_ptr().cast::<u8>());
            assert!(result.error.is_null());
            assert!(result.data.is_null());
            out.assume_init()
        };
        assert_eq!(out, secret);
    }

    #[test]
    fn should_report_the_private_key_size_dpp_checks_for_an_slh_dsa_sha2_128s_key() {
        let size = unsafe { dash_sdk_slh_dsa_sha2_128s_private_key_size() };
        assert_eq!(size, slh_dsa_sha2_128s::SEED_SIZE);
        assert!(slh_dsa_sha2_128s::seed_from_private_key(&vec![1u8; size]).is_ok());
        assert!(slh_dsa_sha2_128s::seed_from_private_key(&vec![1u8; size + 1]).is_err());
        assert!(slh_dsa_sha2_128s::seed_from_private_key(&vec![1u8; size - 1]).is_err());
    }

    #[test]
    fn should_report_the_private_key_size_dpp_checks_for_an_ml_dsa_65_hash256_key() {
        let size = unsafe { dash_sdk_ml_dsa_65_hash256_private_key_size() };
        assert_eq!(size, ml_dsa_65::SEED_SIZE);
        assert!(ml_dsa_65::seed_from_private_key(&vec![1u8; size]).is_ok());
        assert!(ml_dsa_65::seed_from_private_key(&vec![1u8; size + 1]).is_err());
        assert!(ml_dsa_65::seed_from_private_key(&vec![1u8; size - 1]).is_err());
    }

    #[test]
    fn should_refuse_null_pointers() {
        unsafe {
            let mut out = [0u8; 32];
            let result = dash_sdk_private_key_bytes_from_text(std::ptr::null(), out.as_mut_ptr());
            assert!(!result.error.is_null());
            assert_eq!((*result.error).code, DashSDKErrorCode::InvalidParameter);
            dash_sdk_error_free(result.error);
            let text = CString::new(hex::encode([2u8; 32])).expect("no NUL");
            let result = dash_sdk_private_key_bytes_from_text(text.as_ptr(), std::ptr::null_mut());
            assert!(!result.error.is_null());
            assert_eq!((*result.error).code, DashSDKErrorCode::InvalidParameter);
            dash_sdk_error_free(result.error);
        }
    }
}
