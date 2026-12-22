//! Token destroy frozen funds operations

use super::types::DashSDKTokenDestroyFrozenFundsParams;
use super::utils::{
    convert_state_transition_creation_options, extract_user_fee_increase,
    parse_identifier_from_bytes, parse_optional_note, validate_contract_params,
};
use crate::sdk::SDKWrapper;
use crate::types::{
    DashSDKPutSettings, DashSDKStateTransitionCreationOptions, SDKHandle, SignerHandle,
};
use crate::wait_result::{with_wait_result, WaitEvidence};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};
use dash_sdk::dpp::data_contract::TokenContractPosition;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::tokens::builders::destroy::TokenDestroyFrozenFundsTransitionBuilder;
use dash_sdk::platform::tokens::transitions::DestroyFrozenFundsResult;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::IdentityPublicKey;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::sync::Arc;

/// Destroy frozen token funds and wait for confirmation
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized SDKHandle.
/// - `transition_owner_id` must point to at least 32 readable bytes.
/// - `params`, `identity_public_key_handle`, `signer_handle` must be valid pointers to initialized structures.
/// - Optional pointers (`put_settings`, `state_transition_creation_options`) may be null; when non-null they must be valid.
/// - The function may allocate and return heap memory via the DashSDKResult; caller must free it using SDK free routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_token_destroy_frozen_funds(
    sdk_handle: *mut SDKHandle,
    transition_owner_id: *const u8,
    params: *const DashSDKTokenDestroyFrozenFundsParams,
    identity_public_key_handle: *const crate::types::IdentityPublicKeyHandle,
    signer_handle: *const SignerHandle,
    put_settings: *const DashSDKPutSettings,
    state_transition_creation_options: *const DashSDKStateTransitionCreationOptions,
) -> DashSDKResult {
    token_destroy_frozen_funds(
        sdk_handle,
        transition_owner_id,
        params,
        identity_public_key_handle,
        signer_handle,
        put_settings,
        state_transition_creation_options,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_token_destroy_frozen_funds`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_token_destroy_frozen_funds`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_token_destroy_frozen_funds_with_wait_result(
    sdk_handle: *mut SDKHandle,
    transition_owner_id: *const u8,
    params: *const DashSDKTokenDestroyFrozenFundsParams,
    identity_public_key_handle: *const crate::types::IdentityPublicKeyHandle,
    signer_handle: *const SignerHandle,
    put_settings: *const DashSDKPutSettings,
    state_transition_creation_options: *const DashSDKStateTransitionCreationOptions,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        token_destroy_frozen_funds(
            sdk_handle,
            transition_owner_id,
            params,
            identity_public_key_handle,
            signer_handle,
            put_settings,
            state_transition_creation_options,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn token_destroy_frozen_funds(
    sdk_handle: *mut SDKHandle,
    transition_owner_id: *const u8,
    params: *const DashSDKTokenDestroyFrozenFundsParams,
    identity_public_key_handle: *const crate::types::IdentityPublicKeyHandle,
    signer_handle: *const SignerHandle,
    put_settings: *const DashSDKPutSettings,
    state_transition_creation_options: *const DashSDKStateTransitionCreationOptions,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // Validate parameters
    if sdk_handle.is_null()
        || transition_owner_id.is_null()
        || params.is_null()
        || identity_public_key_handle.is_null()
        || signer_handle.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }

    // SAFETY: We've verified all pointers are non-null above
    let wrapper = unsafe { &*(sdk_handle as *const SDKWrapper) };
    let identity_public_key = unsafe { &*(identity_public_key_handle as *const IdentityPublicKey) };
    let signer = unsafe { &*(signer_handle as *const crate::signer::VTableSigner) };
    let params = unsafe { &*params };

    // Convert transition owner ID from bytes
    let transition_owner_id_slice = unsafe { std::slice::from_raw_parts(transition_owner_id, 32) };
    let destroyer_id = match Identifier::from_bytes(transition_owner_id_slice) {
        Ok(id) => id,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid transition owner ID: {}", e),
            ))
        }
    };

    // Validate contract parameters
    let has_serialized_contract = match validate_contract_params(
        params.token_contract_id,
        params.serialized_contract,
        params.serialized_contract_len,
    ) {
        Ok(result) => result,
        Err(e) => return DashSDKResult::error(e.into()),
    };

    // Validate frozen identity ID
    if params.frozen_identity_id.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Frozen identity ID is required".to_string(),
        ));
    }

    let frozen_identity_id = match parse_identifier_from_bytes(params.frozen_identity_id) {
        Ok(id) => id,
        Err(e) => return DashSDKResult::error(e.into()),
    };

    // Parse optional public note
    let public_note = match parse_optional_note(params.public_note) {
        Ok(note) => note,
        Err(e) => return DashSDKResult::error(e.into()),
    };

    let result: Result<TypedWaitResult<DestroyFrozenFundsResult>, FFIError> = wrapper.runtime.block_on(async {
        // Convert FFI types to Rust types
        let settings = crate::identity::convert_put_settings(put_settings);
        let creation_options = convert_state_transition_creation_options(state_transition_creation_options);
        let user_fee_increase = extract_user_fee_increase(put_settings);

        // Get the data contract either by fetching or deserializing
        use dash_sdk::platform::Fetch;
        use dash_sdk::dpp::prelude::DataContract;

        let data_contract = if !has_serialized_contract {
            // Parse and fetch the contract ID
            let token_contract_id_str = match unsafe { CStr::from_ptr(params.token_contract_id) }.to_str() {
                Ok(s) => s,
                Err(e) => return Err(FFIError::from(e)),
            };

            let token_contract_id = match Identifier::from_string(token_contract_id_str, Encoding::Base58) {
                Ok(id) => id,
                Err(e) => {
                    return Err(FFIError::InternalError(format!("Invalid token contract ID: {}", e)))
                }
            };

            // Fetch the data contract
            DataContract::fetch(&wrapper.sdk, token_contract_id)
                .await
                .map_err(FFIError::from)?
                .ok_or_else(|| FFIError::InternalError("Token contract not found".to_string()))?
        } else {
            // Deserialize the provided contract
            let contract_slice = unsafe {
                std::slice::from_raw_parts(
                    params.serialized_contract,
                    params.serialized_contract_len
                )
            };

            use dash_sdk::dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;

            DataContract::versioned_deserialize_untrusted(
                contract_slice,
                false, // skip validation since it's already validated
                wrapper.sdk.version(),
            )
            .map_err(|e| FFIError::InternalError(format!("Failed to deserialize contract: {}", e)))?
        };

        // Create token destroy frozen funds transition builder
        let mut builder = TokenDestroyFrozenFundsTransitionBuilder::new(
            Arc::new(data_contract),
            params.token_position as TokenContractPosition,
            destroyer_id,
            frozen_identity_id,
        );

        // Add optional public note
        if let Some(note) = public_note {
            builder = builder.with_public_note(note);
        }

        // Add settings
        if let Some(settings) = settings {
            builder = builder.with_settings(settings);
        }

        // Add user fee increase
        if user_fee_increase > 0 {
            builder = builder.with_user_fee_increase(user_fee_increase);
        }

        // Add state transition creation options
        if let Some(options) = creation_options {
            builder = builder.with_state_transition_creation_options(options);
        }

        // Use SDK method to destroy frozen funds and wait
        let result = wrapper
            .sdk
            .token_destroy_frozen_funds_with_wait_result(builder, identity_public_key, signer)
            .await
            .map_err(|e| {
                FFIError::sdk_call_failed("Failed to destroy frozen funds and wait", e)
            })?;

        Ok(result)
    });

    match result {
        Ok(waited) => {
            let _destroy_result = evidence.keep(waited);
            DashSDKResult::success(std::ptr::null_mut())
        }
        Err(e) => DashSDKResult::error(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{DashSDKPutSettings, DashSDKStateTransitionCreationOptions, SDKHandle};
    use crate::DashSDKErrorCode;
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dash_sdk::dpp::platform_value::BinaryData;
    use dash_sdk::platform::IdentityPublicKey;
    use std::ffi::{CStr, CString};
    use std::ptr;

    // Helper function to create a mock SDK handle
    fn create_mock_sdk_handle() -> *mut SDKHandle {
        let wrapper = Box::new(crate::sdk::SDKWrapper::new_mock());
        Box::into_raw(wrapper) as *mut SDKHandle
    }

    // Helper function to create a mock identity public key
    fn create_mock_identity_public_key() -> Box<IdentityPublicKey> {
        Box::new(IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![0u8; 33]),
            disabled_at: None,
        }))
    }

    // Mock callbacks for signer
    // Mock async sign callback for the completion-callback signer vtable.
    unsafe extern "C" fn mock_sign_callback(
        _signer: *const std::os::raw::c_void,
        _pubkey_bytes: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
        _data: *const u8,
        _data_len: usize,
        completion_ctx: *mut std::os::raw::c_void,
        completion: crate::signer::SignCompletionCallback,
    ) {
        // Fake 64-byte signature. Completion is invoked synchronously here;
        // that's legal — nothing in VTableSigner requires async completion.
        let signature = [0u8; 64];
        completion(
            completion_ctx,
            signature.as_ptr(),
            signature.len(),
            0,
            std::ptr::null(),
        );
    }

    unsafe extern "C" fn mock_can_sign_callback(
        _signer: *const std::os::raw::c_void,
        _pubkey_bytes: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
    ) -> bool {
        true
    }

    // Helper function to create a mock signer.
    fn create_mock_signer() -> Box<crate::signer::VTableSigner> {
        let vtable = Box::new(crate::signer::SignerVTable {
            sign_async: mock_sign_callback,
            can_sign_with: mock_can_sign_callback,
            destroy: mock_destroy_callback,
        });
        let vtable_ptr = Box::into_raw(vtable);
        // SAFETY: vtable_ptr was just produced by Box::into_raw and we take
        // ownership of it (owns_vtable = true).
        Box::new(unsafe {
            crate::signer::VTableSigner::from_callback(std::ptr::null_mut(), vtable_ptr, true)
        })
    }

    // Mock destroy callback
    unsafe extern "C" fn mock_destroy_callback(_signer: *mut std::os::raw::c_void) {
        // No-op for mock
    }

    fn create_valid_transition_owner_id() -> [u8; 32] {
        [1u8; 32]
    }

    fn create_valid_frozen_identity_id() -> [u8; 32] {
        [2u8; 32]
    }

    fn create_valid_destroy_frozen_funds_params() -> DashSDKTokenDestroyFrozenFundsParams {
        let frozen_id = Box::new(create_valid_frozen_identity_id());
        DashSDKTokenDestroyFrozenFundsParams {
            token_contract_id: CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec")
                .unwrap()
                .into_raw(),
            serialized_contract: ptr::null(),
            serialized_contract_len: 0,
            token_position: 0,
            frozen_identity_id: Box::into_raw(frozen_id) as *const u8,
            public_note: ptr::null(),
        }
    }

    unsafe fn cleanup_destroy_frozen_funds_params(params: &DashSDKTokenDestroyFrozenFundsParams) {
        if !params.token_contract_id.is_null() {
            let _ = CString::from_raw(params.token_contract_id as *mut std::os::raw::c_char);
        }
        if !params.public_note.is_null() {
            let _ = CString::from_raw(params.public_note as *mut std::os::raw::c_char);
        }
        if !params.frozen_identity_id.is_null() {
            let _ = Box::from_raw(params.frozen_identity_id as *mut [u8; 32]);
        }
    }

    fn create_put_settings() -> DashSDKPutSettings {
        DashSDKPutSettings {
            connect_timeout_ms: 0,
            timeout_ms: 0,
            retries: 0,
            ban_failed_address: false,
            identity_nonce_stale_time_s: 0,
            user_fee_increase: 0,
            allow_signing_with_any_security_level: false,
            allow_signing_with_any_purpose: false,
            wait_timeout_ms: 0,
            skip_state_before_block: false,
        }
    }

    #[test]
    fn test_destroy_frozen_funds_with_null_sdk_handle() {
        let transition_owner_id = create_valid_transition_owner_id();
        let params = create_valid_destroy_frozen_funds_params();
        let identity_public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();
        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;
        let signer_handle = Box::into_raw(signer) as *const SignerHandle;
        let put_settings = create_put_settings();
        let state_transition_options: *const DashSDKStateTransitionCreationOptions = ptr::null();

        let result = unsafe {
            dash_sdk_token_destroy_frozen_funds(
                ptr::null_mut(),
                transition_owner_id.as_ptr(),
                &params,
                identity_public_key_handle,
                signer_handle,
                &put_settings,
                state_transition_options,
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            let error_msg = CStr::from_ptr(error.message).to_str().unwrap();
            assert!(error_msg.contains("null"));
        }

        unsafe {
            cleanup_destroy_frozen_funds_params(&params);
        }
    }

    #[test]
    fn test_destroy_frozen_funds_with_null_transition_owner_id() {
        let sdk_handle = create_mock_sdk_handle();
        let params = create_valid_destroy_frozen_funds_params();
        let identity_public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();
        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;
        let signer_handle = Box::into_raw(signer) as *const SignerHandle;
        let put_settings = create_put_settings();
        let state_transition_options: *const DashSDKStateTransitionCreationOptions = ptr::null();

        let result = unsafe {
            dash_sdk_token_destroy_frozen_funds(
                sdk_handle,
                ptr::null(),
                &params,
                identity_public_key_handle,
                signer_handle,
                &put_settings,
                state_transition_options,
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
        }

        unsafe {
            cleanup_destroy_frozen_funds_params(&params);
        }
    }

    #[test]
    fn test_destroy_frozen_funds_with_null_params() {
        let sdk_handle = create_mock_sdk_handle();
        let transition_owner_id = create_valid_transition_owner_id();
        let identity_public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();
        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;
        let signer_handle = Box::into_raw(signer) as *const SignerHandle;
        let put_settings = create_put_settings();
        let state_transition_options: *const DashSDKStateTransitionCreationOptions = ptr::null();

        let result = unsafe {
            dash_sdk_token_destroy_frozen_funds(
                sdk_handle,
                transition_owner_id.as_ptr(),
                ptr::null(),
                identity_public_key_handle,
                signer_handle,
                &put_settings,
                state_transition_options,
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
        }
    }

    #[test]
    fn test_destroy_frozen_funds_with_null_identity_public_key() {
        let sdk_handle = create_mock_sdk_handle();
        let transition_owner_id = create_valid_transition_owner_id();
        let params = create_valid_destroy_frozen_funds_params();
        let signer_handle = std::ptr::dangling::<SignerHandle>();
        let put_settings = create_put_settings();
        let state_transition_options: *const DashSDKStateTransitionCreationOptions = ptr::null();

        let result = unsafe {
            dash_sdk_token_destroy_frozen_funds(
                sdk_handle,
                transition_owner_id.as_ptr(),
                &params,
                ptr::null(),
                signer_handle,
                &put_settings,
                state_transition_options,
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
        }

        unsafe {
            cleanup_destroy_frozen_funds_params(&params);
        }
    }

    #[test]
    fn test_destroy_frozen_funds_with_null_signer() {
        let sdk_handle = create_mock_sdk_handle();
        let transition_owner_id = create_valid_transition_owner_id();
        let params = create_valid_destroy_frozen_funds_params();
        let identity_public_key_handle =
            std::ptr::dangling::<crate::types::IdentityPublicKeyHandle>();
        let put_settings = create_put_settings();
        let state_transition_options: *const DashSDKStateTransitionCreationOptions = ptr::null();

        let result = unsafe {
            dash_sdk_token_destroy_frozen_funds(
                sdk_handle,
                transition_owner_id.as_ptr(),
                &params,
                identity_public_key_handle,
                ptr::null(),
                &put_settings,
                state_transition_options,
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
        }

        unsafe {
            cleanup_destroy_frozen_funds_params(&params);
        }
    }

    #[test]
    fn test_destroy_frozen_funds_with_null_frozen_identity_id() {
        let params = DashSDKTokenDestroyFrozenFundsParams {
            token_contract_id: CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec")
                .unwrap()
                .into_raw(),
            serialized_contract: ptr::null(),
            serialized_contract_len: 0,
            token_position: 0,
            frozen_identity_id: ptr::null(),
            public_note: ptr::null(),
        };

        assert!(params.frozen_identity_id.is_null());
        unsafe {
            cleanup_destroy_frozen_funds_params(&params);
        }
    }

    #[test]
    fn test_destroy_frozen_funds_with_public_note() {
        let public_note = CString::new("Destroying frozen funds").unwrap();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let frozen_id = create_valid_frozen_identity_id();

        let params = DashSDKTokenDestroyFrozenFundsParams {
            token_contract_id: contract_id.as_ptr(),
            serialized_contract: ptr::null(),
            serialized_contract_len: 0,
            token_position: 0,
            frozen_identity_id: frozen_id.as_ptr(),
            public_note: public_note.as_ptr(),
        };

        unsafe {
            let note_str = CStr::from_ptr(params.public_note);
            assert_eq!(note_str.to_str().unwrap(), "Destroying frozen funds");
        }
    }

    #[test]
    fn test_destroy_frozen_funds_with_serialized_contract() {
        let contract_data = [1u8, 2, 3, 4, 5];
        let frozen_id = create_valid_frozen_identity_id();

        let params = DashSDKTokenDestroyFrozenFundsParams {
            token_contract_id: ptr::null(),
            serialized_contract: contract_data.as_ptr(),
            serialized_contract_len: contract_data.len(),
            token_position: 0,
            frozen_identity_id: frozen_id.as_ptr(),
            public_note: ptr::null(),
        };

        assert_eq!(params.serialized_contract_len, 5);
        assert!(!params.serialized_contract.is_null());
        assert!(params.token_contract_id.is_null());
    }

    #[test]
    fn test_destroy_frozen_funds_with_different_token_positions() {
        let mut params = create_valid_destroy_frozen_funds_params();

        let positions: Vec<u16> = vec![0, 1, 100, u16::MAX];

        for position in positions {
            params.token_position = position;
            assert_eq!(params.token_position, position);
        }

        unsafe {
            cleanup_destroy_frozen_funds_params(&params);
        }
    }
}
