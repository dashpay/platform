//! Cryptographic utilities for key validation

use crate::types::{FFINetwork, Network};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult};
use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dash_sdk::dpp::identity::identity_public_key::identity_public_key_for_private_key;
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::platform_value::BinaryData;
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
/// (`KeyType::private_key_matches_public_key_data`). This decodes the arguments and gives
/// dpp's error a code, as [`derive_public_key_data`] does.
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
    let network: Network = network.into();
    key_type
        .private_key_matches_public_key_data(&public_key_data, &private_key_bytes, network)
        .map_err(|e| private_key_error(e, "Failed to check private key"))
}

/// Validate that a private key corresponds to a public key.
///
/// The decision is DPP's ownership check (`KeyType::private_key_matches_public_key_data`), the
/// one the wallet's discovery and the mnemonic resolver's binding use. For `ML_KEM_768` and `ML_KEM_1024` the
/// private key is the 64 byte FIPS 203 seed and the public key its encapsulation key, for
/// `ECDSA_P384` the 48 byte scalar and the compressed point, for `ML_DSA_65_ECDSA_P384` the 80
/// byte seed and scalar and the composite key, for `ML_KEM_768_ECDH_P384` the 112 byte seed and
/// scalar and the composite encapsulation key, for every other key type the private key is 32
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

/// One of an identity's keys as `dash_sdk_identity_public_key_id_for_private_key` takes it:
/// what dpp's choice of the key a private key belongs to reads, and nothing more.
#[repr(C)]
pub struct DashSDKIdentityPublicKeyCandidate {
    /// The key id.
    pub id: u32,
    /// The key type's byte, the dpp `KeyType` number.
    pub key_type: u8,
    /// The key data. May be null when `data_len` is 0.
    pub data: *const u8,
    /// The length of `data` in bytes.
    pub data_len: usize,
    /// The key's `disabled_at` (the time it was disabled, in milliseconds), 0 when it is enabled.
    pub disabled_at: u64,
}

/// The identity key `candidate` describes. dpp's choice reads only a key's id, type, data and
/// whether it is disabled, so the purpose and security level are fixed ones, as in a key built
/// only to be compared (`dash_sdk_signer_can_sign`). A key type byte that names no key type, or
/// null data of a non-zero length, is `InvalidParameter`.
///
/// # Safety
/// `candidate.data` must be null or point to `candidate.data_len` readable bytes.
unsafe fn identity_public_key_from_candidate(
    candidate: &DashSDKIdentityPublicKeyCandidate,
) -> Result<IdentityPublicKey, DashSDKError> {
    let key_type = decode_key_type(candidate.key_type)?;
    let data = if candidate.data_len == 0 {
        Vec::new()
    } else if candidate.data.is_null() {
        return Err(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            format!(
                "Key {} has null data of length {}",
                candidate.id, candidate.data_len
            ),
        ));
    } else {
        std::slice::from_raw_parts(candidate.data, candidate.data_len).to_vec()
    };
    Ok(IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: candidate.id,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: BinaryData::new(data),
        disabled_at: (candidate.disabled_at != 0).then_some(candidate.disabled_at),
    }))
}

/// The id of the key among `keys` that the private key in `private_key_hex` belongs to.
///
/// dpp decides it (`identity_public_key_for_private_key`): of the keys dpp's ownership check
/// (`KeyType::private_key_matches_public_key_data`, as in
/// `dash_sdk_validate_private_key_for_public_key`) matches, an enabled key first, then the lowest
/// key id. More than one key matches when an identity holds one point twice, such as an
/// `ECDSA_SECP256K1` point stored uncompressed and since disabled beside its compressed, enabled
/// replacement; then the enabled one is chosen. A key whose type takes no private key of this
/// size matches nothing. This only builds dpp's keys from `keys` and writes dpp's answer.
///
/// # Parameters
/// * `private_key_hex` - The private key in hex, a NUL-terminated string.
/// * `keys` - The identity's keys. The caller finds the chosen key by the id written, so the ids
///   are expected to be distinct, as an identity's are. May be null when `keys_count` is 0.
/// * `keys_count` - The number of keys at `keys`.
/// * `network` - The network the keys belong to.
/// * `out_found` - Receives whether a key of `keys` holds the private key.
/// * `out_key_id` - Receives that key's id, or 0 when none does.
///
/// # Returns
/// No data on success, with `out_found` and `out_key_id` written; no key holding the private key
/// is a success with `out_found` false. `InvalidParameter` for a null `private_key_hex`,
/// `out_found` or `out_key_id`, a null `keys` with a non-zero `keys_count`, a key with null data
/// of a non-zero length, a private key that is not hex, or a key type byte that names no key
/// type; nothing is written then.
///
/// # Safety
/// - `private_key_hex` must be null or a valid NUL-terminated C string.
/// - `keys` must be null or point to `keys_count` readable `DashSDKIdentityPublicKeyCandidate`
///   values, each of whose `data` is null or points to `data_len` readable bytes.
/// - `out_found` and `out_key_id` must each be null or point to a writable value.
/// - Every pointer must remain valid for the duration of the call; none is retained.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_public_key_id_for_private_key(
    private_key_hex: *const c_char,
    keys: *const DashSDKIdentityPublicKeyCandidate,
    keys_count: usize,
    network: FFINetwork,
    out_found: *mut bool,
    out_key_id: *mut u32,
) -> DashSDKResult {
    let invalid = |message: String| {
        DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            message,
        ))
    };
    if private_key_hex.is_null() || out_found.is_null() || out_key_id.is_null() {
        return invalid("Private key, out_found or out_key_id is null".to_string());
    }
    if keys.is_null() && keys_count > 0 {
        return invalid("Keys are null but keys_count is non-zero".to_string());
    }

    let private_key_str = match CStr::from_ptr(private_key_hex).to_str() {
        Ok(s) => s,
        Err(e) => return invalid(format!("Invalid private key string: {}", e)),
    };
    let private_key = match decode_private_key(private_key_str) {
        Ok(private_key) => private_key,
        Err(error) => return DashSDKResult::error(error),
    };

    let candidates = if keys_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(keys, keys_count)
    };
    let mut identity_keys = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        match identity_public_key_from_candidate(candidate) {
            Ok(key) => identity_keys.push(key),
            Err(error) => return DashSDKResult::error(error),
        }
    }

    let network: Network = network.into();
    let key_id = identity_public_key_for_private_key(&identity_keys, &private_key, network)
        .map(|key| key.id());
    *out_found = key_id.is_some();
    *out_key_id = key_id.unwrap_or(0);
    DashSDKResult::success(std::ptr::null_mut())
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
    use dash_sdk::dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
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

    /// An ML_KEM_768_ECDH_P384 key is matched by the composite encapsulation key of its 112
    /// byte private key, the ML-KEM seed then the P-384 scalar; a private key of another size
    /// is refused, the 64 byte seed of an ML-KEM key among them.
    #[test]
    fn should_validate_an_ml_kem_768_ecdh_p384_key_by_its_112_byte_private_key() {
        let key_type = KeyType::ML_KEM_768_ECDH_P384;
        let private_key = [7u8; 112];
        let encapsulation_key = key_type
            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
            .expect("an encapsulation key");
        assert_eq!(encapsulation_key.len(), 1233);
        assert_eq!(
            validate(&private_key, &encapsulation_key, key_type),
            Ok("true".to_string())
        );
        assert_eq!(
            validate(&[8; 112], &encapsulation_key, key_type),
            Ok("false".to_string())
        );
        for size in [32, 64, 80, 111, 113] {
            let (code, message) = validate(&vec![7; size], &encapsulation_key, key_type)
                .expect_err("expected a size error");
            assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{size} bytes");
            assert!(message.contains("expected 112"), "{size} bytes: {message}");
        }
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

    /// One of an identity's keys, owning the data its candidate points to.
    #[derive(Clone)]
    struct TestKey {
        id: u32,
        key_type: u8,
        data: Vec<u8>,
        disabled_at: u64,
    }

    impl TestKey {
        fn new(id: u32, key_type: KeyType, data: Vec<u8>, disabled_at: u64) -> Self {
            Self {
                id,
                key_type: key_type as u8,
                data,
                disabled_at,
            }
        }

        /// The candidate pointing to `self.data`, null when it is empty, as Swift passes an
        /// empty buffer.
        fn candidate(&self) -> DashSDKIdentityPublicKeyCandidate {
            DashSDKIdentityPublicKeyCandidate {
                id: self.id,
                key_type: self.key_type,
                data: if self.data.is_empty() {
                    std::ptr::null()
                } else {
                    self.data.as_ptr()
                },
                data_len: self.data.len(),
                disabled_at: self.disabled_at,
            }
        }
    }

    /// A disabled key's time.
    const DISABLED_AT: u64 = 1_700_000_000_000;

    /// The point of the secp256k1 private key `secret`, compressed (33 bytes) and uncompressed
    /// (65 bytes).
    fn secp256k1_point(secret: &[u8; 32]) -> (Vec<u8>, Vec<u8>) {
        let point = EcdsaSecretKey::from_bytes(secret)
            .expect("a valid scalar")
            .public_key();
        (
            point.to_compressed().to_vec(),
            point.to_uncompressed().to_vec(),
        )
    }

    /// Calls `dash_sdk_identity_public_key_id_for_private_key` on testnet: `Ok` when it
    /// succeeded, with no data, or the error code and message; the error is freed.
    unsafe fn call_key_id_for_private_key(
        private_key_hex: *const c_char,
        keys: *const DashSDKIdentityPublicKeyCandidate,
        keys_count: usize,
        out_found: *mut bool,
        out_key_id: *mut u32,
    ) -> Result<(), (DashSDKErrorCode, String)> {
        let result = dash_sdk_identity_public_key_id_for_private_key(
            private_key_hex,
            keys,
            keys_count,
            FFINetwork::Testnet,
            out_found,
            out_key_id,
        );
        assert!(result.data.is_null());
        if result.error.is_null() {
            return Ok(());
        }
        let code = (*result.error).code;
        let message = CStr::from_ptr((*result.error).message)
            .to_string_lossy()
            .into_owned();
        dash_sdk_error_free(result.error);
        Err((code, message))
    }

    /// The id of the key of `keys` the export chooses for the private key in `private_key_hex`,
    /// `None` when it writes that no key holds it, or the error code and message. Nothing is
    /// written on an error, and a key id of 0 when no key holds it.
    fn key_id_for(
        private_key_hex: &str,
        keys: &[TestKey],
    ) -> Result<Option<u32>, (DashSDKErrorCode, String)> {
        let private_key_hex = CString::new(private_key_hex).expect("no NUL");
        let candidates: Vec<_> = keys.iter().map(TestKey::candidate).collect();
        let mut found = true;
        let mut key_id = u32::MAX;
        let result = unsafe {
            call_key_id_for_private_key(
                private_key_hex.as_ptr(),
                if candidates.is_empty() {
                    std::ptr::null()
                } else {
                    candidates.as_ptr()
                },
                candidates.len(),
                &mut found,
                &mut key_id,
            )
        };
        match result {
            Ok(()) => {
                if !found {
                    assert_eq!(key_id, 0, "no key id is written when no key holds it");
                }
                Ok(found.then_some(key_id))
            }
            Err(error) => {
                assert!(
                    found && key_id == u32::MAX,
                    "nothing is written on an error"
                );
                Err(error)
            }
        }
    }

    /// The reviewed case: an identity holds one point twice, as key 4 stored uncompressed and
    /// since disabled, and as key 6, its compressed, enabled replacement. The private key is the
    /// key that can still sign, key 6, in whichever order the keys are passed; key 4 only when it
    /// is the one key holding it.
    #[test]
    fn should_choose_the_enabled_compressed_key_over_the_disabled_uncompressed_key_of_its_point() {
        let secret = [2u8; 32];
        let (compressed, uncompressed) = secp256k1_point(&secret);
        let uncompressed_disabled =
            TestKey::new(4, KeyType::ECDSA_SECP256K1, uncompressed, DISABLED_AT);
        let compressed_enabled = TestKey::new(6, KeyType::ECDSA_SECP256K1, compressed, 0);
        let private_key_hex = hex::encode(secret);

        assert_eq!(
            key_id_for(
                &private_key_hex,
                &[uncompressed_disabled.clone(), compressed_enabled.clone()]
            ),
            Ok(Some(6))
        );
        assert_eq!(
            key_id_for(
                &private_key_hex,
                &[compressed_enabled, uncompressed_disabled.clone()]
            ),
            Ok(Some(6))
        );
        assert_eq!(
            key_id_for(&private_key_hex, &[uncompressed_disabled]),
            Ok(Some(4))
        );
    }

    /// A key id is a `u32`: an enabled key whose id does not fit a byte is chosen over a disabled
    /// key of a lower id, and its id comes back whole.
    #[test]
    fn should_write_a_key_id_above_255() {
        let secret = [2u8; 32];
        let (compressed, uncompressed) = secp256k1_point(&secret);
        assert_eq!(
            key_id_for(
                &hex::encode(secret),
                &[
                    TestKey::new(4, KeyType::ECDSA_SECP256K1, uncompressed, DISABLED_AT),
                    TestKey::new(300, KeyType::ECDSA_SECP256K1, compressed, 0),
                ]
            ),
            Ok(Some(300))
        );
    }

    /// No key holds the private key: keys of another point, a key whose type takes a 64 byte
    /// private key (no match rather than an error), a key with no data, and no keys at all.
    #[test]
    fn should_find_no_key_when_no_key_holds_the_private_key() {
        let secret = [2u8; 32];
        let (other_compressed, other_uncompressed) = secp256k1_point(&[3u8; 32]);
        let private_key_hex = hex::encode(secret);
        let keys = [
            TestKey::new(1, KeyType::ECDSA_SECP256K1, other_compressed, 0),
            TestKey::new(2, KeyType::ECDSA_SECP256K1, other_uncompressed, 0),
            TestKey::new(
                3,
                KeyType::ML_KEM_768,
                encapsulation_key(KeyType::ML_KEM_768),
                0,
            ),
            TestKey::new(5, KeyType::ECDSA_SECP256K1, Vec::new(), 0),
        ];
        assert_eq!(key_id_for(&private_key_hex, &keys), Ok(None));
        assert_eq!(key_id_for(&private_key_hex, &[]), Ok(None));
    }

    #[test]
    fn should_refuse_null_pointers_and_keys_it_cannot_build() {
        let secret = [2u8; 32];
        let (compressed, _) = secp256k1_point(&secret);
        let private_key_hex = hex::encode(secret);
        let key = TestKey::new(6, KeyType::ECDSA_SECP256K1, compressed, 0);
        let invalid = |result: Result<Option<u32>, (DashSDKErrorCode, String)>| {
            let (code, message) = result.expect_err("expected a refusal");
            assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{message}");
        };

        invalid(key_id_for("not hex", std::slice::from_ref(&key)));
        let unknown_type = TestKey {
            key_type: 0xFF,
            ..key.clone()
        };
        assert!(KeyType::try_from(0xFFu8).is_err());
        invalid(key_id_for(&private_key_hex, &[unknown_type]));

        let private_key_hex = CString::new(private_key_hex).expect("no NUL");
        let candidate = key.candidate();
        let mut found = true;
        let mut key_id = u32::MAX;
        unsafe {
            invalid(
                call_key_id_for_private_key(
                    std::ptr::null(),
                    &candidate,
                    1,
                    &mut found,
                    &mut key_id,
                )
                .map(|()| None),
            );
            invalid(
                call_key_id_for_private_key(
                    private_key_hex.as_ptr(),
                    &candidate,
                    1,
                    std::ptr::null_mut(),
                    &mut key_id,
                )
                .map(|()| None),
            );
            invalid(
                call_key_id_for_private_key(
                    private_key_hex.as_ptr(),
                    &candidate,
                    1,
                    &mut found,
                    std::ptr::null_mut(),
                )
                .map(|()| None),
            );
            invalid(
                call_key_id_for_private_key(
                    private_key_hex.as_ptr(),
                    std::ptr::null(),
                    1,
                    &mut found,
                    &mut key_id,
                )
                .map(|()| None),
            );
            let null_data = DashSDKIdentityPublicKeyCandidate {
                data: std::ptr::null(),
                ..key.candidate()
            };
            invalid(
                call_key_id_for_private_key(
                    private_key_hex.as_ptr(),
                    &null_data,
                    1,
                    &mut found,
                    &mut key_id,
                )
                .map(|()| None),
            );
        }
        assert!(
            found && key_id == u32::MAX,
            "nothing is written on an error"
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
