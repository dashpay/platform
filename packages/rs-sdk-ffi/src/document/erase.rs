//! Document erase operations
//!
//! An erase removes the retained revisions of a document that has already
//! been deleted on a keep-history type whose schema allows erasure. One
//! transition removes a bounded chunk of revisions; a document retaining
//! more needs several. The first erase must be signed by the document's
//! owner and commits the document to erasure; every erase after that may be
//! signed by any identity. Erase carries no token payment.

use crate::wait_result::{with_wait_result, WaitEvidence};
use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::{Identifier, UserFeeIncrease};
use dash_sdk::platform::documents::transitions::{
    DocumentEraseResult, DocumentEraseTransitionBuilder,
};
use dash_sdk::platform::IdentityPublicKey;
use std::ffi::CStr;
use std::os::raw::c_char;
use tracing::{debug, error, info};

use crate::document::helpers::convert_state_transition_creation_options;
use crate::sdk::SDKWrapper;
use crate::types::{
    DashSDKPutSettings, DashSDKStateTransitionCreationOptions, SDKHandle, SignerHandle,
};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Build and sign an erase transition for a deleted document, returning the
/// serialized state transition without broadcasting it
///
/// `owner_id` is the identity signing and paying for this erase. It must be
/// the document's owner for the first erase of a document and may be any
/// identity for the erases that follow.
///
/// # Safety
/// - `sdk_handle` must be a valid, non-null pointer to an initialized `SDKHandle`.
/// - `document_id`, `owner_id`, `data_contract_id`, and `document_type_name` must be valid, non-null pointers to
///   NUL-terminated C strings that remain valid for the duration of the call.
/// - `identity_public_key_handle` and `signer_handle` must be valid, non-null pointers to initialized structures.
/// - Optional pointers (`put_settings`, `state_transition_creation_options`) may be null; when non-null they must be valid.
/// - On success, the result contains heap-allocated data that must be freed using SDK-provided routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_document_erase(
    sdk_handle: *mut SDKHandle,
    document_id: *const c_char,
    owner_id: *const c_char,
    data_contract_id: *const c_char,
    document_type_name: *const c_char,
    identity_public_key_handle: *const crate::types::IdentityPublicKeyHandle,
    signer_handle: *const SignerHandle,
    put_settings: *const DashSDKPutSettings,
    state_transition_creation_options: *const DashSDKStateTransitionCreationOptions,
) -> DashSDKResult {
    // Validate required parameters
    if sdk_handle.is_null()
        || document_id.is_null()
        || owner_id.is_null()
        || data_contract_id.is_null()
        || document_type_name.is_null()
        || identity_public_key_handle.is_null()
        || signer_handle.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);

    let document_id_str = match CStr::from_ptr(document_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let owner_id_str = match CStr::from_ptr(owner_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let contract_id_str = match CStr::from_ptr(data_contract_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let document_type_name_str = match CStr::from_ptr(document_type_name).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let identity_public_key = &*(identity_public_key_handle as *const IdentityPublicKey);
    let signer = &*(signer_handle as *const crate::signer::VTableSigner);

    let result: Result<Vec<u8>, FFIError> = wrapper.runtime.block_on(async {
        // Parse identifiers (base58 encoded)
        let doc_id = Identifier::from_string(document_id_str, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid document ID: {}", e)))?;

        let owner_identifier = Identifier::from_string(owner_id_str, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid owner ID: {}", e)))?;

        let contract_id = Identifier::from_string(contract_id_str, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid contract ID: {}", e)))?;

        // Resolve the contract through the SDK's current context provider.
        let data_contract = wrapper.data_contract(&contract_id)?;

        // Convert FFI types to Rust types
        let settings = crate::identity::convert_put_settings(put_settings);
        let creation_options =
            convert_state_transition_creation_options(state_transition_creation_options);

        // Extract user fee increase from put_settings or use default
        let user_fee_increase: UserFeeIncrease = if put_settings.is_null() {
            0
        } else {
            (*put_settings).user_fee_increase
        };

        let mut builder = DocumentEraseTransitionBuilder::new(
            data_contract.clone(),
            document_type_name_str.to_string(),
            doc_id,
            owner_identifier,
        );

        if let Some(settings) = settings {
            builder = builder.with_settings(settings);
        }

        if user_fee_increase > 0 {
            builder = builder.with_user_fee_increase(user_fee_increase);
        }

        if let Some(options) = creation_options {
            builder = builder.with_state_transition_creation_options(options);
        }

        let state_transition = builder
            .sign(
                &wrapper.sdk,
                identity_public_key,
                signer,
                wrapper.sdk.version(),
            )
            .await
            .map_err(|e| FFIError::sdk_call_failed("Failed to create erase transition", e))?;

        // Serialize the state transition with bincode
        let config = bincode::config::standard();
        let serialized = bincode::encode_to_vec(&state_transition, config).map_err(|e| {
            FFIError::InternalError(format!("Failed to serialize state transition: {}", e))
        })?;
        debug!(
            size = serialized.len(),
            "[DOCUMENT ERASE] serialized transition size (bytes)"
        );
        debug!(hex = %hex::encode(&serialized), "[DOCUMENT ERASE] state transition hex");
        Ok(serialized)
    });

    match result {
        Ok(serialized_data) => DashSDKResult::success_binary(serialized_data),
        Err(e) => DashSDKResult::error(e.into()),
    }
}

/// Erase a chunk of a deleted document's retained revisions, then wait until
/// the document's absence is observed under a proof
///
/// Success means the transition was broadcast and Platform proved the document
/// absent from ordinary reads as of the proof's block. The document already
/// was absent before the erase ran, so this is an observation of the state the
/// erase affected, not evidence that this erase removed any revision. Whether
/// and how far the erasure progressed is read separately from the document's
/// history (`dash_sdk_document_fetch_history`): its lifecycle block reports
/// the state and the exact number of revisions still retained. Submit another
/// erase while revisions remain.
///
/// # Safety
/// - Same requirements as `dash_sdk_document_erase` regarding pointer validity and lifetimes.
/// - The function may block while waiting for confirmation; input pointers must remain valid throughout.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_document_erase_and_wait(
    sdk_handle: *mut SDKHandle,
    document_id: *const c_char,
    owner_id: *const c_char,
    data_contract_id: *const c_char,
    document_type_name: *const c_char,
    identity_public_key_handle: *const crate::types::IdentityPublicKeyHandle,
    signer_handle: *const SignerHandle,
    put_settings: *const DashSDKPutSettings,
    state_transition_creation_options: *const DashSDKStateTransitionCreationOptions,
) -> DashSDKResult {
    document_erase_and_wait(
        sdk_handle,
        document_id,
        owner_id,
        data_contract_id,
        document_type_name,
        identity_public_key_handle,
        signer_handle,
        put_settings,
        state_transition_creation_options,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_document_erase_and_wait`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_document_erase_and_wait`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_document_erase_and_wait_with_wait_result(
    sdk_handle: *mut SDKHandle,
    document_id: *const c_char,
    owner_id: *const c_char,
    data_contract_id: *const c_char,
    document_type_name: *const c_char,
    identity_public_key_handle: *const crate::types::IdentityPublicKeyHandle,
    signer_handle: *const SignerHandle,
    put_settings: *const DashSDKPutSettings,
    state_transition_creation_options: *const DashSDKStateTransitionCreationOptions,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        document_erase_and_wait(
            sdk_handle,
            document_id,
            owner_id,
            data_contract_id,
            document_type_name,
            identity_public_key_handle,
            signer_handle,
            put_settings,
            state_transition_creation_options,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn document_erase_and_wait(
    sdk_handle: *mut SDKHandle,
    document_id: *const c_char,
    owner_id: *const c_char,
    data_contract_id: *const c_char,
    document_type_name: *const c_char,
    identity_public_key_handle: *const crate::types::IdentityPublicKeyHandle,
    signer_handle: *const SignerHandle,
    put_settings: *const DashSDKPutSettings,
    state_transition_creation_options: *const DashSDKStateTransitionCreationOptions,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // Validate required parameters
    if sdk_handle.is_null()
        || document_id.is_null()
        || owner_id.is_null()
        || data_contract_id.is_null()
        || document_type_name.is_null()
        || identity_public_key_handle.is_null()
        || signer_handle.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }

    info!("[DOCUMENT ERASE] starting document erase operation");

    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let signer = &*(signer_handle as *const crate::signer::VTableSigner);

    let document_id_str = match CStr::from_ptr(document_id).to_str() {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "[DOCUMENT ERASE] failed to parse document ID");
            return DashSDKResult::error(FFIError::from(e).into());
        }
    };

    let owner_id_str = match CStr::from_ptr(owner_id).to_str() {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "[DOCUMENT ERASE] failed to parse owner ID");
            return DashSDKResult::error(FFIError::from(e).into());
        }
    };

    let contract_id_str = match CStr::from_ptr(data_contract_id).to_str() {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "[DOCUMENT ERASE] failed to parse contract ID");
            return DashSDKResult::error(FFIError::from(e).into());
        }
    };

    let document_type_name_str = match CStr::from_ptr(document_type_name).to_str() {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "[DOCUMENT ERASE] failed to parse document type name");
            return DashSDKResult::error(FFIError::from(e).into());
        }
    };

    let identity_public_key = &*(identity_public_key_handle as *const IdentityPublicKey);

    debug!(
        document_type = document_type_name_str,
        "[DOCUMENT ERASE] document type"
    );
    debug!(
        document_id = document_id_str,
        "[DOCUMENT ERASE] document id"
    );
    debug!(owner_id = owner_id_str, "[DOCUMENT ERASE] owner id");

    let result: Result<Identifier, FFIError> = wrapper.runtime.block_on(async {
        // Parse identifiers (base58 encoded)
        let doc_id = Identifier::from_string(document_id_str, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid document ID: {}", e)))?;

        let owner_identifier = Identifier::from_string(owner_id_str, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid owner ID: {}", e)))?;

        let contract_id = Identifier::from_string(contract_id_str, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid contract ID: {}", e)))?;

        // Resolve the contract through the SDK's current context provider.
        let data_contract = wrapper.data_contract(&contract_id)?;

        // Convert FFI types to Rust types
        let settings = crate::identity::convert_put_settings(put_settings);
        let creation_options =
            convert_state_transition_creation_options(state_transition_creation_options);

        // Extract user fee increase from put_settings or use default
        let user_fee_increase: UserFeeIncrease = if put_settings.is_null() {
            0
        } else {
            (*put_settings).user_fee_increase
        };

        debug!("[DOCUMENT ERASE] building document erase transition");

        let mut builder = DocumentEraseTransitionBuilder::new(
            data_contract.clone(),
            document_type_name_str.to_string(),
            doc_id,
            owner_identifier,
        );

        if let Some(settings) = settings {
            debug!("[DOCUMENT ERASE] adding put settings");
            builder = builder.with_settings(settings);
        }

        if user_fee_increase > 0 {
            debug!(user_fee_increase, "[DOCUMENT ERASE] setting user fee increase");
            builder = builder.with_user_fee_increase(user_fee_increase);
        }

        if let Some(options) = creation_options {
            debug!("[DOCUMENT ERASE] adding state transition creation options");
            builder = builder.with_state_transition_creation_options(options);
        }

        debug!("[DOCUMENT ERASE] calling SDK document_erase");
        debug!(key_id = identity_public_key.id(), purpose = ?identity_public_key.purpose(), security_level = ?identity_public_key.security_level(), key_type = ?identity_public_key.key_type(), "[DOCUMENT ERASE] identity public key info");

        let result = wrapper
            .sdk
            .document_erase_with_wait_result(builder, identity_public_key, signer)
            .await
            .map_err(|e| {
                error!(error = %e, key_id = identity_public_key.id(), "[DOCUMENT ERASE] SDK call failed");
                FFIError::sdk_call_failed("Failed to erase document and wait", e)
            })?;
        let result = evidence.keep(result);

        info!("[DOCUMENT ERASE] SDK call completed successfully");

        let DocumentEraseResult::AbsentAsOfProof(absent_id) = result;

        Ok(absent_id)
    });

    match result {
        Ok(_absent_id) => {
            info!("[DOCUMENT ERASE] erase broadcast; document absence observed under proof");
            DashSDKResult::success(std::ptr::null_mut())
        }
        Err(e) => {
            error!(error = ?e, "[DOCUMENT ERASE] document erase failed");
            DashSDKResult::error(e.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::*;
    use crate::DashSDKErrorCode;

    use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dash_sdk::platform::IdentityPublicKey;

    use std::ffi::{CStr, CString};
    use std::ptr;

    #[test]
    fn should_classify_malformed_erase_identifiers_as_invalid_parameter() {
        let sdk = create_mock_sdk_handle();
        let valid = CString::new(Identifier::from([1; 32]).to_string(Encoding::Base58)).unwrap();
        let invalid = CString::new("not-base58-0OIl").unwrap();
        let name = CString::new("note").unwrap();
        let key = create_mock_identity_public_key();
        let signer = create_mock_signer();
        let mut observed = Vec::new();
        for export in [dash_sdk_document_erase, dash_sdk_document_erase_and_wait] {
            for malformed in 0..3 {
                let mut ids = [valid.as_ptr(); 3];
                ids[malformed] = invalid.as_ptr();
                let result = unsafe {
                    export(
                        sdk,
                        ids[0],
                        ids[1],
                        ids[2],
                        name.as_ptr(),
                        ptr::from_ref(key.as_ref()).cast(),
                        ptr::from_ref(signer.as_ref()).cast(),
                        ptr::null(),
                        ptr::null(),
                    )
                };
                assert!(!result.error.is_null());
                unsafe {
                    observed.push((*result.error).code);
                    crate::dash_sdk_error_free(result.error);
                }
            }
        }
        destroy_mock_sdk_handle(sdk);
        assert_eq!(observed, vec![DashSDKErrorCode::InvalidParameter; 6]);
    }

    fn assert_erase_uses_current_context_provider(wait_for_result: bool, expected_context: &str) {
        let contract = create_mock_data_contract();
        let contract_id = CString::new(contract.id().to_string(Encoding::Base58)).unwrap();
        let sdk_handle = create_mock_sdk_handle_with_current_contracts(vec![*contract]);
        let document_id =
            CString::new(Identifier::new([2; 32]).to_string(Encoding::Base58)).unwrap();
        let owner_id = CString::new(Identifier::new([1; 32]).to_string(Encoding::Base58)).unwrap();
        let document_type_name = CString::new("missing_document_type").unwrap();
        let public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();
        let erase = if wait_for_result {
            dash_sdk_document_erase_and_wait
        } else {
            dash_sdk_document_erase
        };

        let result = unsafe {
            erase(
                sdk_handle,
                document_id.as_ptr(),
                owner_id.as_ptr(),
                contract_id.as_ptr(),
                document_type_name.as_ptr(),
                ptr::from_ref(public_key.as_ref()).cast(),
                ptr::from_ref(signer.as_ref()).cast(),
                ptr::null(),
                ptr::null(),
            )
        };
        assert!(!result.error.is_null());
        let (code, message) = unsafe {
            let error = &*result.error;
            let details = (
                error.code,
                CStr::from_ptr(error.message).to_string_lossy().into_owned(),
            );
            crate::dash_sdk_error_free(result.error);
            details
        };
        destroy_mock_sdk_handle(sdk_handle);

        assert_eq!(code, DashSDKErrorCode::InternalError);
        assert!(message.contains(expected_context), "{message}");
        assert!(message.contains("document type not found"), "{message}");
    }

    #[test]
    fn should_sign_erase_using_the_current_context_provider() {
        assert_erase_uses_current_context_provider(false, "Failed to create erase transition");
    }

    #[test]
    fn should_erase_and_wait_using_the_current_context_provider() {
        assert_erase_uses_current_context_provider(true, "Failed to erase document and wait");
    }

    #[test]
    fn test_erase_with_null_sdk_handle() {
        let identity_public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();

        let document_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let owner_id = CString::new("4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF").unwrap();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let document_type_name = CString::new("testDoc").unwrap();

        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;
        let signer_handle = Box::into_raw(signer) as *const SignerHandle;

        let put_settings = create_put_settings();

        let result = unsafe {
            dash_sdk_document_erase(
                ptr::null_mut(), // null SDK handle
                document_id.as_ptr(),
                owner_id.as_ptr(),
                contract_id.as_ptr(),
                document_type_name.as_ptr(),
                identity_public_key_handle,
                signer_handle,
                &put_settings,
                ptr::null(),
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            let error_msg = CStr::from_ptr(error.message).to_str().unwrap();
            assert!(error_msg.contains("null"));
            crate::dash_sdk_error_free(result.error);
        }

        // Clean up
        unsafe {
            let _ = Box::from_raw(identity_public_key_handle as *mut IdentityPublicKey);
            let _ = Box::from_raw(signer_handle as *mut crate::signer::VTableSigner);
        }
    }

    #[test]
    fn test_erase_with_null_document() {
        let sdk_handle = create_mock_sdk_handle();
        let identity_public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();

        let owner_id = CString::new("4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF").unwrap();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let document_type_name = CString::new("testDoc").unwrap();

        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;
        let signer_handle = Box::into_raw(signer) as *const SignerHandle;

        let put_settings = create_put_settings();

        let result = unsafe {
            dash_sdk_document_erase(
                sdk_handle,
                ptr::null(), // null document_id
                owner_id.as_ptr(),
                contract_id.as_ptr(),
                document_type_name.as_ptr(),
                identity_public_key_handle,
                signer_handle,
                &put_settings,
                ptr::null(),
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
        }

        // Clean up
        unsafe {
            let _ = Box::from_raw(identity_public_key_handle as *mut IdentityPublicKey);
            let _ = Box::from_raw(signer_handle as *mut crate::signer::VTableSigner);
        }
        destroy_mock_sdk_handle(sdk_handle);
    }

    #[test]
    fn test_erase_with_null_data_contract() {
        let sdk_handle = create_mock_sdk_handle();
        let identity_public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();

        let document_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let owner_id = CString::new("4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF").unwrap();
        let document_type_name = CString::new("testDoc").unwrap();

        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;
        let signer_handle = Box::into_raw(signer) as *const SignerHandle;

        let put_settings = create_put_settings();

        let result = unsafe {
            dash_sdk_document_erase(
                sdk_handle,
                document_id.as_ptr(),
                owner_id.as_ptr(),
                ptr::null(), // null data contract ID
                document_type_name.as_ptr(),
                identity_public_key_handle,
                signer_handle,
                &put_settings,
                ptr::null(),
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
        }

        // Clean up
        unsafe {
            let _ = Box::from_raw(identity_public_key_handle as *mut IdentityPublicKey);
            let _ = Box::from_raw(signer_handle as *mut crate::signer::VTableSigner);
        }
        destroy_mock_sdk_handle(sdk_handle);
    }

    #[test]
    fn test_erase_with_null_document_type_name() {
        let sdk_handle = create_mock_sdk_handle();
        let identity_public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();

        let document_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let owner_id = CString::new("4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF").unwrap();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();

        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;
        let signer_handle = Box::into_raw(signer) as *const SignerHandle;

        let put_settings = create_put_settings();

        let result = unsafe {
            dash_sdk_document_erase(
                sdk_handle,
                document_id.as_ptr(),
                owner_id.as_ptr(),
                contract_id.as_ptr(),
                ptr::null(), // null document type name
                identity_public_key_handle,
                signer_handle,
                &put_settings,
                ptr::null(),
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
        }

        // Clean up
        unsafe {
            let _ = Box::from_raw(identity_public_key_handle as *mut IdentityPublicKey);
            let _ = Box::from_raw(signer_handle as *mut crate::signer::VTableSigner);
        }
        destroy_mock_sdk_handle(sdk_handle);
    }

    #[test]
    fn test_erase_with_null_identity_public_key() {
        let sdk_handle = create_mock_sdk_handle();
        let signer = create_mock_signer();

        let document_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let owner_id = CString::new("4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF").unwrap();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let document_type_name = CString::new("testDoc").unwrap();

        let signer_handle = Box::into_raw(signer) as *const SignerHandle;

        let put_settings = create_put_settings();

        let result = unsafe {
            dash_sdk_document_erase(
                sdk_handle,
                document_id.as_ptr(),
                owner_id.as_ptr(),
                contract_id.as_ptr(),
                document_type_name.as_ptr(),
                ptr::null(), // null identity public key handle
                signer_handle,
                &put_settings,
                ptr::null(),
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
        }

        // Clean up
        unsafe {
            let _ = Box::from_raw(signer_handle as *mut crate::signer::VTableSigner);
        }
        destroy_mock_sdk_handle(sdk_handle);
    }

    #[test]
    fn test_erase_with_null_signer() {
        let sdk_handle = create_mock_sdk_handle();
        let identity_public_key = create_mock_identity_public_key();

        let document_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let owner_id = CString::new("4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF").unwrap();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let document_type_name = CString::new("testDoc").unwrap();

        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;

        let put_settings = create_put_settings();

        let result = unsafe {
            dash_sdk_document_erase(
                sdk_handle,
                document_id.as_ptr(),
                owner_id.as_ptr(),
                contract_id.as_ptr(),
                document_type_name.as_ptr(),
                identity_public_key_handle,
                ptr::null(), // null signer
                &put_settings,
                ptr::null(),
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
        }

        // Clean up
        unsafe {
            let _ = Box::from_raw(identity_public_key_handle as *mut IdentityPublicKey);
        }
        destroy_mock_sdk_handle(sdk_handle);
    }

    #[test]
    fn test_erase_and_wait_with_null_parameters() {
        let sdk_handle = create_mock_sdk_handle();
        let identity_public_key = create_mock_identity_public_key();
        let signer = create_mock_signer();

        let document_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let owner_id = CString::new("4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF").unwrap();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let document_type_name = CString::new("testDoc").unwrap();

        let identity_public_key_handle =
            Box::into_raw(identity_public_key) as *const crate::types::IdentityPublicKeyHandle;
        let signer_handle = Box::into_raw(signer) as *const SignerHandle;

        let put_settings = create_put_settings();

        // Test with null SDK handle
        let result = unsafe {
            dash_sdk_document_erase_and_wait(
                ptr::null_mut(),
                document_id.as_ptr(),
                owner_id.as_ptr(),
                contract_id.as_ptr(),
                document_type_name.as_ptr(),
                identity_public_key_handle,
                signer_handle,
                &put_settings,
                ptr::null(),
            )
        };

        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
        }

        // Clean up
        unsafe {
            let _ = Box::from_raw(identity_public_key_handle as *mut IdentityPublicKey);
            let _ = Box::from_raw(signer_handle as *mut crate::signer::VTableSigner);
        }
        destroy_mock_sdk_handle(sdk_handle);
    }
}
