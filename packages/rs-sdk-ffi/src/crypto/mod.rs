//! Cryptographic utilities for key validation

use crate::types::{FFINetwork, Network};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult};
use dash_sdk::dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::ProtocolError;
use simple_signer::private_key_from_text;
use std::ffi::{c_char, CStr};
use zeroize::Zeroizing;

/// The private key bytes in `private_key_hex`, wiped when dropped.
fn decode_private_key(private_key_hex: &str) -> Result<Zeroizing<Vec<u8>>, DashSDKError> {
    hex::decode(private_key_hex)
        .map(Zeroizing::new)
        .map_err(|e| {
            DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid private key hex: {}", e),
            )
        })
}

/// The key type whose byte is `key_type`.
fn decode_key_type(key_type: u8) -> Result<KeyType, DashSDKError> {
    KeyType::try_from(key_type).map_err(|_| {
        DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            format!("Invalid key type: {}", key_type),
        )
    })
}

/// dpp's refusal of a private key, with a code: a private key of the wrong size is dpp's
/// verdict, in dpp's words, and only gets the code of a bad argument; any other failure is
/// `CryptoError`, its message prefixed with `context`.
fn private_key_error(error: ProtocolError, context: &str) -> DashSDKError {
    match error {
        ProtocolError::PrivateKeySizeError { .. }
        | ProtocolError::PrivateKeyWrongSizeError { .. } => {
            DashSDKError::new(DashSDKErrorCode::InvalidParameter, error.to_string())
        }
        error => DashSDKError::new(
            DashSDKErrorCode::CryptoError,
            format!("{}: {}", context, error),
        ),
    }
}

/// The public key data DPP derives from the private key in `private_key_hex` for `key_type`.
///
/// DPP decides which size a key type's private key has (32 bytes, the 64 byte seed of an
/// ML-KEM key, the 48 byte scalar of an ECDSA_P384 key, or the 80 byte seed and scalar of an
/// ML_DSA_65_ECDSA_P384 key) and derives the key (`KeyType::public_key_data_from_private_key_slice`); this
/// only decodes the hex and gives dpp's error a code. A private key dpp refuses for its size
/// is `InvalidParameter` with dpp's message, any other failure to derive is `CryptoError`.
fn derive_public_key_data(
    private_key_hex: &str,
    key_type: u8,
    network: FFINetwork,
) -> Result<Vec<u8>, DashSDKError> {
    let private_key_bytes = decode_private_key(private_key_hex)?;
    let key_type = decode_key_type(key_type)?;
    let network: Network = network.into();
    key_type
        .public_key_data_from_private_key_slice(&private_key_bytes, network)
        .map_err(|e| private_key_error(e, "Failed to derive public key"))
}

/// Whether the private key in `private_key_hex` is the private key of the identity key of
/// `key_type` whose data is `public_key_hex`: dpp's ownership check
/// (`IdentityPublicKey::validate_private_key_slice`), asked of a key holding that data. This
/// decodes the arguments and gives dpp's error a code, as [`derive_public_key_data`] does.
fn private_key_matches_public_key_data(
    private_key_hex: &str,
    public_key_hex: &str,
    key_type: u8,
    network: FFINetwork,
) -> Result<bool, DashSDKError> {
    let private_key_bytes = decode_private_key(private_key_hex)?;
    let key_type = decode_key_type(key_type)?;
    let public_key_data = hex::decode(public_key_hex).map_err(|e| {
        DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            format!("Invalid public key hex: {}", e),
        )
    })?;
    // Only the key type and data are read by the check; the rest is any valid key's.
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: public_key_data.into(),
        disabled_at: None,
    }
    .into();
    let network: Network = network.into();
    key.validate_private_key_slice(&private_key_bytes, network)
        .map_err(|e| private_key_error(e, "Failed to check private key"))
}

/// Validate that a private key corresponds to a public key.
///
/// The decision is DPP's ownership check (`IdentityPublicKey::validate_private_key_slice`), the
/// one the wallet's discovery and signer bindings use. For `ML_KEM_768` and `ML_KEM_1024` the
/// private key is the 64 byte FIPS 203 seed and the public key its encapsulation key, for
/// `ECDSA_P384` the 48 byte scalar and the compressed point, for `ML_DSA_65_ECDSA_P384` the 80
/// byte seed and scalar and the composite key, for every other key type the private key is 32
/// bytes. An `ECDSA_SECP256K1` public key is matched by its point, compressed (33 bytes) or
/// uncompressed (65 bytes); an `ECDSA_HASH160` one by the hash of the compressed point.
///
/// Returns the string "true" when the private key is the public key's and "false" otherwise
/// (also for a private key that is no valid key of its type). A private key of the wrong size
/// for its key type is an `InvalidParameter` error.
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

    let is_valid = match private_key_matches_public_key_data(
        private_key_str,
        public_key_str,
        key_type,
        network,
    ) {
        Ok(is_valid) => is_valid,
        Err(error) => return DashSDKResult::error(error),
    };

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
/// - `private_key_hex` must be a valid, non-null pointer to a NUL-terminated C string holding the private key in hex
///   (32 bytes, the 64 byte seed of an ML-KEM key type, the 48 byte scalar of an ECDSA_P384
///   key, or the 80 byte seed and scalar of an ML_DSA_65_ECDSA_P384 key) and remain valid for
///   the duration of the call.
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

    match derive_public_key_data(private_key_str, key_type, network) {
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
        Err(error) => DashSDKResult::error(error),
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

/// The size in bytes of a private key of the given key type.
///
/// The size is dpp's `KeyType::private_key_size` (the 64 byte seed for the ML-KEM types, the
/// 48 byte scalar for ECDSA_P384, the 80 byte seed and scalar for ML_DSA_65_ECDSA_P384, 32
/// bytes for every other type), so callers keep no copy of the rule.
///
/// # Parameters
/// * `key_type` - The key type's byte.
///
/// # Returns
/// The size in bytes, or 0 for a byte that names no key type (no key type has a private key
/// of 0 bytes, so 0 only means "unknown").
///
/// # Safety
/// This function takes no pointers and is safe to call with any byte.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_key_type_private_key_size(key_type: u8) -> usize {
    match KeyType::try_from(key_type) {
        Ok(key_type) => key_type.private_key_size(),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dash_sdk_error_free, dash_sdk_string_free};
    use dash_sdk::dpp::dashcore::PrivateKey;
    use dash_sdk::dpp::util::ml_kem;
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
                assert!(message.contains("expected 64"), "{key_type}: {message}");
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
                "Private key wrong size: expected 32, got 64".to_string()
            ))
        );
    }

    /// An `ECDSA_SECP256K1` key Platform holds uncompressed (65 bytes) is matched by its point,
    /// as dpp's ownership check and the signer match it; the uncompressed key of another point
    /// is not. A secp256k1 scalar of zero is no key's private key.
    #[test]
    fn should_match_an_uncompressed_ecdsa_key_by_its_point() {
        use dash_sdk::dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;

        let point = |secret: &[u8; 32]| {
            EcdsaSecretKey::from_bytes(secret)
                .expect("a valid scalar")
                .public_key()
        };
        let secret = [2u8; 32];
        let uncompressed = point(&secret).to_uncompressed();
        assert_eq!(
            validate(&secret, &uncompressed, KeyType::ECDSA_SECP256K1),
            Ok("true".to_string())
        );
        assert_eq!(
            validate(
                &secret,
                &point(&secret).to_compressed(),
                KeyType::ECDSA_SECP256K1
            ),
            Ok("true".to_string())
        );
        assert_eq!(
            validate(
                &secret,
                &point(&[3u8; 32]).to_uncompressed(),
                KeyType::ECDSA_SECP256K1
            ),
            Ok("false".to_string())
        );
        assert_eq!(
            validate(&[0u8; 32], &uncompressed, KeyType::ECDSA_SECP256K1),
            Ok("false".to_string())
        );
        // An ECDSA_HASH160 key is matched by the hash of the compressed point, as before.
        let hash = KeyType::ECDSA_HASH160
            .public_key_data_from_private_key_data(&secret, Network::Testnet)
            .expect("a key hash");
        assert_eq!(
            validate(&secret, &hash, KeyType::ECDSA_HASH160),
            Ok("true".to_string())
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

    #[test]
    fn should_return_dpp_private_key_size_for_every_key_type_and_zero_for_an_unknown_byte() {
        for key_type in KeyType::all_key_types() {
            let size = unsafe { dash_sdk_key_type_private_key_size(key_type as u8) };
            assert_eq!(size, key_type.private_key_size(), "{key_type}");
        }
        for key_type in ML_KEM_KEY_TYPES {
            let size = unsafe { dash_sdk_key_type_private_key_size(key_type as u8) };
            assert_eq!(size, 64, "{key_type}");
        }
        let size = unsafe { dash_sdk_key_type_private_key_size(KeyType::ECDSA_SECP256K1 as u8) };
        assert_eq!(size, 32);
        for byte in [0xFEu8, 0xFF] {
            assert!(KeyType::try_from(byte).is_err(), "{byte} names a key type");
            let size = unsafe { dash_sdk_key_type_private_key_size(byte) };
            assert_eq!(size, 0, "{byte}");
        }
    }
}
