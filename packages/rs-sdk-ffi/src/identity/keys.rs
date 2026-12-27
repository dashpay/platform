//! Identity key selection operations

use crate::types::{IdentityHandle, IdentityPublicKeyHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult};
use dash_sdk::dpp::identity::accessors::IdentityGettersV0;
use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dash_sdk::dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dash_sdk::dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};
use dash_sdk::dpp::prelude::Identity;
use dash_sdk::platform::transition::put_contract::{
    contract_write_signing_key, CONTRACT_CREATE_SIGNING_LEVELS, CONTRACT_UPDATE_SIGNING_LEVELS,
};

/// State transition type for key selection
#[repr(C)]
pub enum StateTransitionType {
    IdentityUpdate = 0,
    IdentityTopUp = 1,
    IdentityCreditTransfer = 2,
    IdentityCreditWithdrawal = 3,
    DocumentsBatch = 4,
    DataContractCreate = 5,
    DataContractUpdate = 6,
}

/// Get the appropriate signing key for a state transition
///
/// This function finds a key that meets the purpose and security level requirements
/// for the specified state transition type. A key with a budget or an expiry is returned only
/// when no other key qualifies, and never for a data contract create or update, which Platform
/// refuses when such a key signs it.
///
/// # Parameters
/// - `identity_handle`: Handle to the identity
/// - `transition_type`: Type of state transition to be signed
///
/// # Returns
/// - Handle to the identity public key on success
/// - Error if no suitable key is found
///
/// # Safety
/// - `identity_handle` must be a valid, non-null pointer to an `IdentityHandle` that remains valid for the duration of the call.
/// - On success, the returned `DashSDKResult` contains a heap-allocated handle which must be destroyed with the SDK's
///   corresponding destroy function.
/// - Passing invalid or dangling pointers results in undefined behavior.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_get_signing_key_for_transition(
    identity_handle: *const IdentityHandle,
    transition_type: StateTransitionType,
) -> DashSDKResult {
    if identity_handle.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Identity handle is null".to_string(),
        ));
    }

    let identity = &*(identity_handle as *const Identity);

    let contract_write_levels = match transition_type {
        StateTransitionType::DataContractCreate => Some(&CONTRACT_CREATE_SIGNING_LEVELS[..]),
        StateTransitionType::DataContractUpdate => Some(&CONTRACT_UPDATE_SIGNING_LEVELS[..]),
        _ => None,
    };
    if let Some(levels) = contract_write_levels {
        return match contract_write_signing_key(identity, levels) {
            Some(key) => {
                let handle = Box::into_raw(Box::new(key.clone())) as *mut IdentityPublicKeyHandle;
                DashSDKResult::success(handle as *mut std::os::raw::c_void)
            }
            None => DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::NotFound,
                format!(
                    "No AUTHENTICATION key without a budget or an expiry found at a security \
                     level of {levels:?}"
                ),
            )),
        };
    }

    // Determine purpose and security level requirements based on transition type
    let (required_purposes, required_security_levels) = match transition_type {
        StateTransitionType::IdentityCreditTransfer
        | StateTransitionType::IdentityCreditWithdrawal => {
            // Transfer and withdrawal require TRANSFER purpose at CRITICAL level
            (vec![Purpose::TRANSFER], vec![SecurityLevel::CRITICAL])
        }
        _ => {
            // All other transitions use AUTHENTICATION purpose
            // and can use HIGH or CRITICAL security levels
            (
                vec![Purpose::AUTHENTICATION],
                vec![SecurityLevel::HIGH, SecurityLevel::CRITICAL],
            )
        }
    };

    // A key whose expiry has passed the wall clock cannot sign any more (the block time
    // trails the wall clock by seconds at most).
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default();

    // Search for keys matching the requirements, preferring lower security levels
    for security_level in required_security_levels.iter() {
        for purpose in required_purposes.iter() {
            let matching_keys: Vec<&IdentityPublicKey> = identity
                .public_keys()
                .values()
                .filter(|key| {
                    key.purpose() == *purpose
                        && key.security_level() == *security_level
                        && key.disabled_at().is_none() // Only consider enabled keys
                        && !key.is_expired_at(now_ms)
                })
                .collect();

            if !matching_keys.is_empty() {
                // A key without limits first: a key with a budget or an expiry is an
                // application key, taken only when nothing else qualifies.
                let key = matching_keys
                    .iter()
                    .find(|key| !key.has_limits())
                    .copied()
                    .unwrap_or(matching_keys[0])
                    .clone();
                let handle = Box::into_raw(Box::new(key)) as *mut IdentityPublicKeyHandle;
                return DashSDKResult::success(handle as *mut std::os::raw::c_void);
            }
        }
    }

    // If no suitable key found, return error
    let error_msg = match transition_type {
        StateTransitionType::IdentityCreditTransfer
        | StateTransitionType::IdentityCreditWithdrawal => {
            "No TRANSFER key found at CRITICAL security level".to_string()
        }
        _ => "No AUTHENTICATION key found at HIGH or CRITICAL security level".to_string(),
    };

    DashSDKResult::error(DashSDKError::new(DashSDKErrorCode::NotFound, error_msg))
}

/// Whether an authentication key at `key_level` may sign a document whose type
/// requires `required_level`
/// ([`SecurityLevel::document_signing_levels`](dash_sdk::dpp::identity::SecurityLevel::document_signing_levels)):
/// a `MASTER` key signs only for a requirement of `MASTER`, although it is the
/// strongest.
///
/// Both are security level numbers (0 = MASTER, 1 = CRITICAL, 2 = HIGH,
/// 3 = MEDIUM); `false` for any other number.
#[no_mangle]
pub extern "C" fn dash_sdk_document_signing_level_allowed(
    required_level: u8,
    key_level: u8,
) -> bool {
    match (
        SecurityLevel::try_from(required_level),
        SecurityLevel::try_from(key_level),
    ) {
        (Ok(required), Ok(key)) => required.document_signing_levels().contains(&key),
        _ => false,
    }
}

/// Get the private key data for a transfer key
///
/// This function retrieves the private key data that corresponds to the
/// lowest security level transfer key. In a real implementation, this would
/// interface with a secure key storage system.
///
/// # Parameters
/// - `identity_handle`: Handle to the identity
/// - `key_index`: The key index from the identity public key
///
/// # Returns
/// - 32-byte private key data on success
/// - Error if key not found or not accessible
///
/// # Safety
/// - `identity_handle` must be a valid, non-null pointer to an `IdentityHandle`.
/// - This function returns its result inside `DashSDKResult`; any heap pointers within must be freed using SDK routines.
/// - Passing invalid or dangling pointers results in undefined behavior.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_get_transfer_private_key(
    identity_handle: *const IdentityHandle,
    key_index: u32,
) -> DashSDKResult {
    let _ = (identity_handle, key_index);
    // TODO: This is a placeholder implementation
    // In a real implementation, this would:
    // 1. Verify the caller has access to the private keys
    // 2. Retrieve the private key from secure storage (keychain, hardware wallet, etc.)
    // 3. Return the private key data

    DashSDKResult::error(DashSDKError::new(
        DashSDKErrorCode::NotImplemented,
        "Private key retrieval not implemented. Keys should be managed by the wallet layer."
            .to_string(),
    ))
}

/// Get the key ID from an identity public key
///
/// # Safety
/// - `key_handle` must be a valid, non-null pointer to an `IdentityPublicKeyHandle`.
/// - Returns 0 if the pointer is null.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_public_key_get_id(
    key_handle: *const IdentityPublicKeyHandle,
) -> u32 {
    if key_handle.is_null() {
        return 0;
    }

    let key = &*(key_handle as *const IdentityPublicKey);
    key.id()
}

/// Create an identity public key handle from key data
///
/// This function creates an identity public key handle from the raw key data
/// without needing to fetch the identity from the network.
///
/// # Parameters
/// - `key_id`: The key ID
/// - `key_type`: The key type, a dpp `KeyType` value (0 = ECDSA_SECP256K1, 1 = BLS12_381, 2 = ECDSA_HASH160, 3 = BIP13_SCRIPT_HASH, 4 = ED25519_HASH160 and the later ones); dpp's `KeyType::try_from` decides which bytes are key types
/// - `purpose`: The key purpose (0 = Authentication, 1 = Encryption, 2 = Decryption, 3 = Transfer, 4 = SystemTransfer, 5 = Voting)
/// - `security_level`: The security level (0 = Master, 1 = Critical, 2 = High, 3 = Medium)
/// - `public_key_data`: The public key data
/// - `public_key_data_len`: Length of the public key data
/// - `read_only`: Whether the key is read-only
/// - `disabled_at`: Optional timestamp when the key was disabled (0 if not disabled)
///
/// # Returns
/// - Handle to the identity public key on success
/// - Error if parameters are invalid
///
/// # Safety
/// - `public_key_data` must be a valid, non-null pointer to a buffer of `public_key_data_len` readable bytes.
/// - All scalar parameters are passed by value.
/// - On success, returns a heap-allocated handle which must be destroyed with the SDK's destroy function.
/// - Passing invalid or dangling pointers results in undefined behavior.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_public_key_create_from_data(
    key_id: u32,
    key_type: u8,
    purpose: u8,
    security_level: u8,
    public_key_data: *const u8,
    public_key_data_len: usize,
    read_only: bool,
    disabled_at: u64,
) -> DashSDKResult {
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::identity::{
        KeyType, Purpose as DPPPurpose, SecurityLevel as DPPSecurityLevel,
    };

    if public_key_data.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Public key data is null".to_string(),
        ));
    }

    // Convert key type. Which bytes are key types is dpp's to say, so a key type added
    // there is read here without a second list to keep in step.
    let key_type = match KeyType::try_from(key_type) {
        Ok(key_type) => key_type,
        Err(_) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid key type: {}", key_type),
            ))
        }
    };

    // Convert purpose
    let purpose = match purpose {
        0 => DPPPurpose::AUTHENTICATION,
        1 => DPPPurpose::ENCRYPTION,
        2 => DPPPurpose::DECRYPTION,
        3 => DPPPurpose::TRANSFER,
        4 => DPPPurpose::SYSTEM,
        5 => DPPPurpose::VOTING,
        _ => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid purpose: {}", purpose),
            ))
        }
    };

    // Convert security level
    let security_level = match security_level {
        0 => DPPSecurityLevel::MASTER,
        1 => DPPSecurityLevel::CRITICAL,
        2 => DPPSecurityLevel::HIGH,
        3 => DPPSecurityLevel::MEDIUM,
        _ => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid security level: {}", security_level),
            ))
        }
    };

    // Copy public key data
    let key_data = std::slice::from_raw_parts(public_key_data, public_key_data_len).to_vec();

    // Create the identity public key
    let public_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: key_id,
        key_type,
        purpose,
        security_level,
        data: key_data.into(),
        read_only,
        disabled_at: if disabled_at > 0 {
            Some(disabled_at)
        } else {
            None
        },
        contract_bounds: None,
    });

    let handle = Box::into_raw(Box::new(public_key)) as *mut IdentityPublicKeyHandle;
    DashSDKResult::success(handle as *mut std::os::raw::c_void)
}

/// Serialize an identity public key to bytes
/// Returns the serialized bytes and their length
///
/// # Safety
/// - `key_handle` must be a valid, non-null pointer to an `IdentityPublicKeyHandle`.
/// - `out_bytes` and `out_len` must be valid, non-null pointers to writable memory.
/// - Caller must free the returned buffer with the appropriate SDK-provided free function.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_public_key_to_bytes(
    key_handle: *const IdentityPublicKeyHandle,
    out_bytes: *mut *mut u8,
    out_len: *mut usize,
) -> DashSDKResult {
    if key_handle.is_null() || out_bytes.is_null() || out_len.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Null parameter provided".to_string(),
        ));
    }

    let key = &*(key_handle as *const IdentityPublicKey);

    // Serialize using bincode
    let config = bincode::config::standard();
    match bincode::encode_to_vec(key, config) {
        Ok(bytes) => {
            let boxed = bytes.into_boxed_slice();
            let len = boxed.len();
            let ptr = Box::into_raw(boxed) as *mut u8;
            *out_bytes = ptr;
            *out_len = len;
            DashSDKResult::success(std::ptr::null_mut())
        }
        Err(e) => DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InternalError,
            format!("Failed to serialize public key: {}", e),
        )),
    }
}

/// Free an identity public key handle
///
/// # Safety
/// - `handle` must be a pointer previously returned by this SDK or null (no-op).
/// - After this call, `handle` becomes invalid and must not be used again.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_public_key_destroy(
    handle: *mut IdentityPublicKeyHandle,
) {
    if !handle.is_null() {
        let _ = Box::from_raw(handle as *mut IdentityPublicKey);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::dash_sdk_error_free;
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::identity::v0::IdentityV0;
    use dash_sdk::dpp::identity::KeyType;
    use dash_sdk::dpp::prelude::Identifier;
    use std::ffi::CStr;

    /// The constructor reads the key type through dpp's own conversion, so every key type dpp
    /// knows is accepted, the post-quantum ones included, and a byte that names none is an
    /// `InvalidParameter` error.
    #[test]
    fn should_create_a_public_key_of_every_dpp_key_type_and_refuse_a_byte_that_names_none() {
        for key_type in KeyType::all_key_types() {
            let data = vec![7u8; key_type.default_size()];
            let result = unsafe {
                dash_sdk_identity_public_key_create_from_data(
                    1,
                    key_type as u8,
                    0,
                    2,
                    data.as_ptr(),
                    data.len(),
                    false,
                    0,
                )
            };
            assert!(result.error.is_null(), "{key_type}");
            let handle = result.data as *mut IdentityPublicKeyHandle;
            let key = unsafe { &*(handle as *const IdentityPublicKey) };
            assert_eq!(key.key_type(), key_type);
            assert_eq!(key.data().as_slice(), data.as_slice());
            unsafe { dash_sdk_identity_public_key_destroy(handle) };
        }

        for not_a_key_type in [200u8, 0xFF] {
            assert!(KeyType::try_from(not_a_key_type).is_err());
            let data = [7u8; 33];
            let result = unsafe {
                dash_sdk_identity_public_key_create_from_data(
                    1,
                    not_a_key_type,
                    0,
                    2,
                    data.as_ptr(),
                    data.len(),
                    false,
                    0,
                )
            };
            assert!(result.data.is_null(), "{not_a_key_type}");
            assert!(!result.error.is_null(), "{not_a_key_type}");
            assert!(matches!(
                unsafe { &*result.error }.code,
                DashSDKErrorCode::InvalidParameter
            ));
            unsafe { dash_sdk_error_free(result.error) };
        }
    }

    /// A key with a budget is taken for a document when no other key qualifies, and never for a
    /// contract create or update, which Platform refuses when such a key signs it.
    #[test]
    fn should_give_no_key_with_limits_for_a_contract_write() {
        let key = |id: u32, security_level| {
            IdentityPublicKey::from(IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: vec![2; 33].into(),
                disabled_at: None,
            })
        };
        let critical = |id| key(id, SecurityLevel::CRITICAL);
        let limited = || critical(1).with_limits(Some(1_000), None);
        let pick = |keys: Vec<IdentityPublicKey>, transition_type| {
            let identity = Identity::V0(IdentityV0 {
                id: Identifier::from([1; 32]),
                public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
                balance: 0,
                revision: 0,
            });
            let result = unsafe {
                dash_sdk_identity_get_signing_key_for_transition(
                    &identity as *const Identity as *const IdentityHandle,
                    transition_type,
                )
            };
            if !result.error.is_null() {
                assert!(matches!(
                    unsafe { &*result.error }.code,
                    DashSDKErrorCode::NotFound
                ));
                let message = unsafe { CStr::from_ptr((*result.error).message) }
                    .to_str()
                    .unwrap()
                    .to_string();
                unsafe { dash_sdk_error_free(result.error) };
                return Err(message);
            }
            let handle = result.data as *mut IdentityPublicKeyHandle;
            let id = unsafe { &*(handle as *const IdentityPublicKey) }.id();
            unsafe { dash_sdk_identity_public_key_destroy(handle) };
            Ok(id)
        };

        assert_eq!(
            pick(vec![limited()], StateTransitionType::DocumentsBatch),
            Ok(1)
        );
        for contract_write in [
            || StateTransitionType::DataContractCreate,
            || StateTransitionType::DataContractUpdate,
        ] {
            let refusal = pick(vec![limited()], contract_write()).unwrap_err();
            assert!(
                refusal.contains("without a budget or an expiry"),
                "{refusal}"
            );
            assert_eq!(pick(vec![limited(), critical(2)], contract_write()), Ok(2));
        }

        // A HIGH key signs a create and never an update
        let high = || key(3, SecurityLevel::HIGH);
        let create = || StateTransitionType::DataContractCreate;
        let update = || StateTransitionType::DataContractUpdate;
        assert_eq!(pick(vec![critical(2), high()], create()), Ok(3));
        assert_eq!(pick(vec![critical(2), high()], update()), Ok(2));
        assert!(pick(vec![high()], update()).is_err());
    }

    /// A `MASTER` key signs no document whose type requires another level, and a
    /// number that is no level allows nothing.
    #[test]
    fn should_allow_the_levels_that_sign_a_document_of_the_required_level() {
        let allowed = |required| -> Vec<u8> {
            (0..=4)
                .filter(|key| dash_sdk_document_signing_level_allowed(required, *key))
                .collect()
        };
        assert_eq!(allowed(0), [0]);
        assert_eq!(allowed(1), [1]);
        assert_eq!(allowed(2), [1, 2]);
        assert_eq!(allowed(3), [1, 2, 3]);
        assert!(allowed(4).is_empty());
    }
}
