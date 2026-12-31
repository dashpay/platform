//! Identity put-to-platform operations
//!
//! Each put checks the identity's keys at the protocol version the network proves first
//! (`CheckedIdentityCreate`), so keys Platform would refuse, and charge the asset lock for, are
//! refused with `IdentityCreateKeysRefused` before anything is signed or sent.

use crate::wait_result::{with_wait_result, WaitEvidence};
use dash_sdk::dpp::prelude::Identity;
use dash_sdk::platform::transition::checked_identity_create::CheckedIdentityCreate;
use std::os::raw::c_char;

use crate::identity::helpers::{
    convert_put_settings, create_chain_asset_lock_proof, create_instant_asset_lock_proof,
    parse_private_key,
};
use crate::sdk::SDKWrapper;
use crate::types::{DashSDKPutSettings, DashSDKResultDataType, IdentityHandle, SDKHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Put identity to platform with instant lock proof
///
/// # Safety
/// - `sdk_handle`, `identity_handle`, `instant_lock_bytes`, `transaction_bytes`, `private_key`, and `signer_handle`
///   must be valid, non-null pointers. Buffer pointers must reference at least the specified lengths.
/// - `put_settings` may be null; if non-null it must be valid for the duration of the call.
/// - On success, returns serialized data; any heap memory inside the result must be freed using SDK routines.
///
/// # Parameters
/// - `instant_lock_bytes`: Serialized InstantLock data
/// - `transaction_bytes`: Serialized Transaction data
/// - `output_index`: Index of the output in the transaction payload
/// - `private_key`: 32-byte private key associated with the asset lock
/// - `put_settings`: Optional settings for the operation (can be null for defaults)
///
/// # Errors
/// `IdentityCreateKeysRefused` when Platform at the protocol version the network proves would
/// refuse the identity's keys: checked before anything is signed or sent, so the asset lock is
/// untouched.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_put_to_platform_with_instant_lock(
    sdk_handle: *mut SDKHandle,
    identity_handle: *const IdentityHandle,
    instant_lock_bytes: *const u8,
    instant_lock_len: usize,
    transaction_bytes: *const u8,
    transaction_len: usize,
    output_index: u32,
    private_key: *const [u8; 32],
    signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
) -> DashSDKResult {
    // Validate parameters
    if sdk_handle.is_null()
        || identity_handle.is_null()
        || instant_lock_bytes.is_null()
        || transaction_bytes.is_null()
        || private_key.is_null()
        || signer_handle.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let identity = &*(identity_handle as *const Identity);
    let signer = &*(signer_handle as *const crate::signer::VTableSigner);

    let result: Result<Vec<u8>, FFIError> = wrapper.runtime.block_on(async {
        // Create instant asset lock proof
        let asset_lock_proof = create_instant_asset_lock_proof(
            instant_lock_bytes,
            instant_lock_len,
            transaction_bytes,
            transaction_len,
            output_index,
        )?;

        // Parse private key
        let private_key = parse_private_key(private_key)?;

        // Convert settings
        let settings = convert_put_settings(put_settings);

        // Refuse keys Platform would refuse before the asset lock pays for them
        let checked = CheckedIdentityCreate::check_now(&wrapper.sdk, identity)
            .await
            .map_err(FFIError::IdentityCreateKeysRefused)?;
        let state_transition = checked
            .put_to_platform_with_private_key(asset_lock_proof, &private_key, signer, settings)
            .await
            .map_err(|e| FFIError::sdk_call_failed("Failed to put identity to platform", e))?;

        // Serialize the state transition with bincode
        let config = bincode::config::standard();
        bincode::encode_to_vec(&state_transition, config).map_err(|e| {
            FFIError::InternalError(format!("Failed to serialize state transition: {}", e))
        })
    });

    match result {
        Ok(serialized_data) => DashSDKResult::success_binary(serialized_data),
        Err(e) => DashSDKResult::error(e.into()),
    }
}

/// Put identity to platform with instant lock proof and wait for confirmation
///
/// # Safety
/// - Same requirements as `dash_sdk_identity_put_to_platform_with_instant_lock`.
/// - The function may block while waiting for confirmation; input pointers must remain valid throughout.
/// - On success, returns a heap-allocated handle which must be destroyed with the SDK's destroy function.
///
/// # Parameters
/// - `instant_lock_bytes`: Serialized InstantLock data
/// - `transaction_bytes`: Serialized Transaction data
/// - `output_index`: Index of the output in the transaction payload
/// - `private_key`: 32-byte private key associated with the asset lock
/// - `put_settings`: Optional settings for the operation (can be null for defaults)
///
/// # Errors
/// `IdentityCreateKeysRefused` when Platform at the protocol version the network proves would
/// refuse the identity's keys: checked before anything is signed or sent, so the asset lock is
/// untouched.
///
/// # Returns
/// Handle to the confirmed identity on success
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_put_to_platform_with_instant_lock_and_wait(
    sdk_handle: *mut SDKHandle,
    identity_handle: *const IdentityHandle,
    instant_lock_bytes: *const u8,
    instant_lock_len: usize,
    transaction_bytes: *const u8,
    transaction_len: usize,
    output_index: u32,
    private_key: *const [u8; 32],
    signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
) -> DashSDKResult {
    identity_put_to_platform_with_instant_lock_and_wait(
        sdk_handle,
        identity_handle,
        instant_lock_bytes,
        instant_lock_len,
        transaction_bytes,
        transaction_len,
        output_index,
        private_key,
        signer_handle,
        put_settings,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_identity_put_to_platform_with_instant_lock_and_wait`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// For a create, the evidence's `state_before_block` shows the keys the create names as
/// absent before its block (`verified_entries`), not a whole identity.
///
/// # Safety
/// - As for [`dash_sdk_identity_put_to_platform_with_instant_lock_and_wait`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_put_to_platform_with_instant_lock_and_wait_with_wait_result(
    sdk_handle: *mut SDKHandle,
    identity_handle: *const IdentityHandle,
    instant_lock_bytes: *const u8,
    instant_lock_len: usize,
    transaction_bytes: *const u8,
    transaction_len: usize,
    output_index: u32,
    private_key: *const [u8; 32],
    signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        identity_put_to_platform_with_instant_lock_and_wait(
            sdk_handle,
            identity_handle,
            instant_lock_bytes,
            instant_lock_len,
            transaction_bytes,
            transaction_len,
            output_index,
            private_key,
            signer_handle,
            put_settings,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn identity_put_to_platform_with_instant_lock_and_wait(
    sdk_handle: *mut SDKHandle,
    identity_handle: *const IdentityHandle,
    instant_lock_bytes: *const u8,
    instant_lock_len: usize,
    transaction_bytes: *const u8,
    transaction_len: usize,
    output_index: u32,
    private_key: *const [u8; 32],
    signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // Validate parameters
    if sdk_handle.is_null()
        || identity_handle.is_null()
        || instant_lock_bytes.is_null()
        || transaction_bytes.is_null()
        || private_key.is_null()
        || signer_handle.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let identity = &*(identity_handle as *const Identity);
    let signer = &*(signer_handle as *const crate::signer::VTableSigner);

    let result: Result<Identity, FFIError> = wrapper.runtime.block_on(async {
        // Create instant asset lock proof
        let asset_lock_proof = create_instant_asset_lock_proof(
            instant_lock_bytes,
            instant_lock_len,
            transaction_bytes,
            transaction_len,
            output_index,
        )?;

        // Parse private key
        let private_key = parse_private_key(private_key)?;

        // Convert settings
        let settings = convert_put_settings(put_settings);

        // Refuse keys Platform would refuse before the asset lock pays for them
        let checked = CheckedIdentityCreate::check_now(&wrapper.sdk, identity)
            .await
            .map_err(FFIError::IdentityCreateKeysRefused)?;
        let confirmed_identity = checked
            .put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
                asset_lock_proof,
                &private_key,
                signer,
                settings,
            )
            .await
            .map_err(|e| {
                FFIError::sdk_call_failed("Failed to put identity to platform and wait", e)
            })?;
        let confirmed_identity = evidence.keep(confirmed_identity);

        Ok(confirmed_identity)
    });

    match result {
        Ok(confirmed_identity) => {
            let handle = Box::into_raw(Box::new(confirmed_identity)) as *mut IdentityHandle;
            DashSDKResult::success_handle(
                handle as *mut std::os::raw::c_void,
                DashSDKResultDataType::ResultIdentityHandle,
            )
        }
        Err(e) => DashSDKResult::error(e.into()),
    }
}

/// Put identity to platform with chain lock proof
///
/// # Safety
/// - `sdk_handle`, `identity_handle`, `out_point`, `private_key`, and `signer_handle` must be valid, non-null pointers.
/// - `out_point` must reference 36 readable bytes; `private_key` must reference 32 readable bytes.
/// - `put_settings` may be null; if non-null it must be valid for the duration of the call.
/// - On success, returns serialized data; any heap memory inside the result must be freed using SDK routines.
///
/// # Parameters
/// - `core_chain_locked_height`: Core height at which the transaction was chain locked
/// - `out_point`: 36-byte OutPoint (32-byte txid + 4-byte vout)
/// - `private_key`: 32-byte private key associated with the asset lock
/// - `put_settings`: Optional settings for the operation (can be null for defaults)
///
/// # Errors
/// `IdentityCreateKeysRefused` when Platform at the protocol version the network proves would
/// refuse the identity's keys: checked before anything is signed or sent, so the asset lock is
/// untouched.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_put_to_platform_with_chain_lock(
    sdk_handle: *mut SDKHandle,
    identity_handle: *const IdentityHandle,
    core_chain_locked_height: u32,
    out_point: *const [u8; 36],
    private_key: *const [u8; 32],
    signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
) -> DashSDKResult {
    // Validate parameters
    if sdk_handle.is_null()
        || identity_handle.is_null()
        || out_point.is_null()
        || private_key.is_null()
        || signer_handle.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let identity = &*(identity_handle as *const Identity);
    let signer = &*(signer_handle as *const crate::signer::VTableSigner);

    let result: Result<Vec<u8>, FFIError> = wrapper.runtime.block_on(async {
        // Create chain asset lock proof
        let asset_lock_proof = create_chain_asset_lock_proof(core_chain_locked_height, out_point)?;

        // Parse private key
        let private_key = parse_private_key(private_key)?;

        // Convert settings
        let settings = convert_put_settings(put_settings);

        // Refuse keys Platform would refuse before the asset lock pays for them
        let checked = CheckedIdentityCreate::check_now(&wrapper.sdk, identity)
            .await
            .map_err(FFIError::IdentityCreateKeysRefused)?;
        let state_transition = checked
            .put_to_platform_with_private_key(asset_lock_proof, &private_key, signer, settings)
            .await
            .map_err(|e| FFIError::sdk_call_failed("Failed to put identity to platform", e))?;

        // Serialize the state transition with bincode
        let config = bincode::config::standard();
        bincode::encode_to_vec(&state_transition, config).map_err(|e| {
            FFIError::InternalError(format!("Failed to serialize state transition: {}", e))
        })
    });

    match result {
        Ok(serialized_data) => DashSDKResult::success_binary(serialized_data),
        Err(e) => DashSDKResult::error(e.into()),
    }
}

/// Put identity to platform with chain lock proof and wait for confirmation
///
/// # Safety
/// - Same requirements as `dash_sdk_identity_put_to_platform_with_chain_lock`.
/// - The function may block while waiting for confirmation; input pointers must remain valid throughout.
/// - On success, returns a heap-allocated handle which must be destroyed with the SDK's destroy function.
///
/// # Parameters
/// - `core_chain_locked_height`: Core height at which the transaction was chain locked
/// - `out_point`: 36-byte OutPoint (32-byte txid + 4-byte vout)
/// - `private_key`: 32-byte private key associated with the asset lock
/// - `put_settings`: Optional settings for the operation (can be null for defaults)
///
/// # Errors
/// `IdentityCreateKeysRefused` when Platform at the protocol version the network proves would
/// refuse the identity's keys: checked before anything is signed or sent, so the asset lock is
/// untouched.
///
/// # Returns
/// Handle to the confirmed identity on success
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_put_to_platform_with_chain_lock_and_wait(
    sdk_handle: *mut SDKHandle,
    identity_handle: *const IdentityHandle,
    core_chain_locked_height: u32,
    out_point: *const [u8; 36],
    private_key: *const [u8; 32],
    signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
) -> DashSDKResult {
    identity_put_to_platform_with_chain_lock_and_wait(
        sdk_handle,
        identity_handle,
        core_chain_locked_height,
        out_point,
        private_key,
        signer_handle,
        put_settings,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_identity_put_to_platform_with_chain_lock_and_wait`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// For a create, the evidence's `state_before_block` shows the keys the create names as
/// absent before its block (`verified_entries`), not a whole identity.
///
/// # Safety
/// - As for [`dash_sdk_identity_put_to_platform_with_chain_lock_and_wait`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_put_to_platform_with_chain_lock_and_wait_with_wait_result(
    sdk_handle: *mut SDKHandle,
    identity_handle: *const IdentityHandle,
    core_chain_locked_height: u32,
    out_point: *const [u8; 36],
    private_key: *const [u8; 32],
    signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        identity_put_to_platform_with_chain_lock_and_wait(
            sdk_handle,
            identity_handle,
            core_chain_locked_height,
            out_point,
            private_key,
            signer_handle,
            put_settings,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn identity_put_to_platform_with_chain_lock_and_wait(
    sdk_handle: *mut SDKHandle,
    identity_handle: *const IdentityHandle,
    core_chain_locked_height: u32,
    out_point: *const [u8; 36],
    private_key: *const [u8; 32],
    signer_handle: *const crate::types::SignerHandle,
    put_settings: *const DashSDKPutSettings,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    // Validate parameters
    if sdk_handle.is_null()
        || identity_handle.is_null()
        || out_point.is_null()
        || private_key.is_null()
        || signer_handle.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let identity = &*(identity_handle as *const Identity);
    let signer = &*(signer_handle as *const crate::signer::VTableSigner);

    let result: Result<Identity, FFIError> = wrapper.runtime.block_on(async {
        // Create chain asset lock proof
        let asset_lock_proof = create_chain_asset_lock_proof(core_chain_locked_height, out_point)?;

        // Parse private key
        let private_key = parse_private_key(private_key)?;

        // Convert settings
        let settings = convert_put_settings(put_settings);

        // Refuse keys Platform would refuse before the asset lock pays for them
        let checked = CheckedIdentityCreate::check_now(&wrapper.sdk, identity)
            .await
            .map_err(FFIError::IdentityCreateKeysRefused)?;
        let confirmed_identity = checked
            .put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
                asset_lock_proof,
                &private_key,
                signer,
                settings,
            )
            .await
            .map_err(|e| {
                FFIError::sdk_call_failed("Failed to put identity to platform and wait", e)
            })?;
        let confirmed_identity = evidence.keep(confirmed_identity);

        Ok(confirmed_identity)
    });

    match result {
        Ok(confirmed_identity) => {
            let handle = Box::into_raw(Box::new(confirmed_identity)) as *mut IdentityHandle;
            DashSDKResult::success_handle(
                handle as *mut std::os::raw::c_void,
                DashSDKResultDataType::ResultIdentityHandle,
            )
        }
        Err(e) => DashSDKResult::error(e.into()),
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
    use dash_sdk::dpp::dashcore::consensus::serialize;
    use dash_sdk::dpp::prelude::AssetLockProof;
    use dash_sdk::dpp::tests::fixtures::instant_asset_lock_proof_fixture;
    use std::ffi::CStr;
    use std::ptr;
    use std::sync::atomic::Ordering;

    /// Calls the four asset-lock puts with `identity` and `signer`, and returns each one's
    /// error code and message, freeing the error.
    unsafe fn put_with_each_proof(
        sdk: *mut SDKHandle,
        identity: *const IdentityHandle,
        signer: *const SignerHandle,
    ) -> Vec<(DashSDKErrorCode, u32, String)> {
        let AssetLockProof::Instant(proof) = instant_asset_lock_proof_fixture(None, None) else {
            panic!("the fixture is an instant asset lock proof");
        };
        let instant_lock = serialize(proof.instant_lock());
        let transaction = serialize(proof.transaction());
        let out_point = [7u8; 36];
        let private_key = [1u8; 32];
        [
            dash_sdk_identity_put_to_platform_with_instant_lock(
                sdk,
                identity,
                instant_lock.as_ptr(),
                instant_lock.len(),
                transaction.as_ptr(),
                transaction.len(),
                0,
                &private_key,
                signer,
                ptr::null(),
            ),
            dash_sdk_identity_put_to_platform_with_instant_lock_and_wait(
                sdk,
                identity,
                instant_lock.as_ptr(),
                instant_lock.len(),
                transaction.as_ptr(),
                transaction.len(),
                0,
                &private_key,
                signer,
                ptr::null(),
            ),
            dash_sdk_identity_put_to_platform_with_chain_lock(
                sdk,
                identity,
                1_000,
                &out_point,
                &private_key,
                signer,
                ptr::null(),
            ),
            dash_sdk_identity_put_to_platform_with_chain_lock_and_wait(
                sdk,
                identity,
                1_000,
                &out_point,
                &private_key,
                signer,
                ptr::null(),
            ),
        ]
        .into_iter()
        .map(|result| {
            assert!(result.data.is_null(), "the mock SDK accepts no put");
            let error = &*result.error;
            let outcome = (
                error.code,
                error.consensus_code,
                CStr::from_ptr(error.message).to_string_lossy().into_owned(),
            );
            dash_sdk_error_free(result.error);
            outcome
        })
        .collect()
    }

    /// From protocol version 16 Platform refuses a new ECDSA_HASH160 key and charges the
    /// asset lock for it: every put refuses it first, before it signs anything, with a code no
    /// sent transition gives and no consensus code of Platform's.
    #[test]
    fn should_refuse_a_hash160_key_before_signing_on_a_network_at_16() {
        let sdk = create_mock_sdk_handle_on_network(16);
        let identity = create_identity_with_a_hash160_key();
        let (signer, signed) = create_counting_signer();
        let outcomes = unsafe {
            put_with_each_proof(
                sdk,
                &*identity as *const Identity as *const IdentityHandle,
                &*signer as *const VTableSigner as *const SignerHandle,
            )
        };
        for (code, consensus_code, message) in outcomes {
            assert_eq!(
                code,
                DashSDKErrorCode::IdentityCreateKeysRefused,
                "{message}"
            );
            assert_eq!(code as u32, 12);
            assert_eq!(consensus_code, 0, "{message}");
            assert!(
                message.contains("refused before anything was sent")
                    && message.contains("protocol version 16"),
                "{message}"
            );
        }
        assert_eq!(signed.load(Ordering::SeqCst), 0, "nothing was signed");
        destroy_mock_sdk_handle(sdk);
    }

    /// The network's proved version decides: while it runs 15, the same keys pass the check
    /// and every put goes on to sign the master key. A secp256k1 master key by itself passes
    /// at 16 too.
    #[test]
    fn should_go_on_to_the_put_with_keys_the_network_takes() {
        for (network, identity) in [
            (15, create_identity_with_a_hash160_key()),
            (15, create_identity_with_classical_master_key()),
            (16, create_identity_with_classical_master_key()),
        ] {
            let sdk = create_mock_sdk_handle_on_network(network);
            let (signer, signed) = create_counting_signer();
            let outcomes = unsafe {
                put_with_each_proof(
                    sdk,
                    &*identity as *const Identity as *const IdentityHandle,
                    &*signer as *const VTableSigner as *const SignerHandle,
                )
            };
            for (code, _, message) in outcomes {
                assert_ne!(
                    code,
                    DashSDKErrorCode::IdentityCreateKeysRefused,
                    "at {network}: {message}"
                );
            }
            assert_eq!(
                signed.load(Ordering::SeqCst),
                4,
                "at {network}: each put signed the master key"
            );
            destroy_mock_sdk_handle(sdk);
        }
    }
}
