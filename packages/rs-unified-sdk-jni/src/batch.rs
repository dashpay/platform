//! One ordered item list per call. Copy a failure envelope into the caller's
//! slot before throwing the ordinary SDK exception, preserving both channels.

use crate::private_documents::{read_32, try_read_32};
use crate::results::throw_sdk_error;
use crate::support::{
    guard, paid_jstring, read_jcstring, take_pwffi_error, throw_handback_failure,
    throw_pwffi_result, throw_recovery_input_error, throw_sdk_exception,
};
use jni::objects::{JByteArray, JObject, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_FALSE};
use jni::JNIEnv;
use platform_wallet_ffi::batch::{
    platform_wallet_batch_execute, platform_wallet_batch_list_pending,
    platform_wallet_batch_resolve_pending, platform_wallet_batch_retry_pending,
};
use platform_wallet_ffi::{
    platform_wallet_string_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use rs_sdk_ffi::{
    dash_sdk_batch_execute, dash_sdk_result_free, dash_sdk_string_free, DashSDKPutSettings,
    DashSDKResult, IdentityPublicKeyHandle, SDKHandle, SignerHandle,
};
use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

struct SdkResult<'a>(&'a mut DashSDKResult);

impl Drop for SdkResult<'_> {
    fn drop(&mut self) {
        // The SDK result owns either its success string or its error.
        unsafe { dash_sdk_result_free(self.0) }
    }
}

/// A separate out-parameter owns its string even on an early return.
struct Output {
    value: *mut c_char,
    free: unsafe extern "C" fn(*mut c_char),
}

impl Output {
    fn new(free: unsafe extern "C" fn(*mut c_char)) -> Self {
        Self {
            value: ptr::null_mut(),
            free,
        }
    }

    fn text(&self) -> Result<Option<&str>, std::str::Utf8Error> {
        if self.value.is_null() {
            return Ok(None);
        }
        // The FFI wrote a NUL-terminated string owned by this output.
        unsafe { CStr::from_ptr(self.value) }.to_str().map(Some)
    }

    fn deliver_error(&self, env: &mut JNIEnv, slot: &JObjectArray) -> bool {
        match self.text() {
            Ok(None) => return true,
            Ok(Some(json)) => {
                if let Ok(value) = env.new_string(json) {
                    if env.set_object_array_element(slot, 0, value).is_ok() {
                        return true;
                    }
                }
            }
            Err(_) => {}
        }
        handback_failed(env);
        false
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if !self.value.is_null() {
            unsafe { (self.free)(self.value) }
        }
    }
}

fn handback_failed(env: &mut JNIEnv) -> jstring {
    throw_handback_failure(
        env,
        PlatformWalletFFIResultCode::ErrorDeserialization,
        "Cannot return the batch outcome. Do not sign again until resolved.",
    );
    ptr::null_mut()
}

/// The outcome a submission that succeeded wrote, as a Java string, or null when it wrote none
/// or the JVM cannot make the string, whose exception is cleared. The result code alone says that
/// the batch went through, so nothing here fails it: Kotlin reads the null as an outcome not
/// written. `text` is null or a NUL-terminated string that outlives the call.
unsafe fn submitted_outcome(env: &mut JNIEnv, text: *const c_char) -> jstring {
    if text.is_null() {
        return ptr::null_mut();
    }
    match env.new_string(CStr::from_ptr(text).to_string_lossy()) {
        Ok(json) => json.into_raw(),
        Err(_) => {
            let _ = env.exception_clear();
            ptr::null_mut()
        }
    }
}

fn checked_fee(handles: &[jlong], fee: jint) -> Result<u16, &'static str> {
    if handles.contains(&0) {
        return Err("A required batch handle was null");
    }
    u16::try_from(fee).map_err(|_| "userFeeIncrease must fit a u16")
}

/// The settings `dash_sdk_batch_execute` takes, or none when every value is its default.
fn sdk_put_settings(fee: u16, prove_state_before_block: jboolean) -> Option<DashSDKPutSettings> {
    let skip_state_before_block = prove_state_before_block == JNI_FALSE;
    (fee != 0 || skip_state_before_block).then_some(DashSDKPutSettings {
        connect_timeout_ms: 0,
        timeout_ms: 0,
        retries: 0,
        ban_failed_address: true,
        identity_nonce_stale_time_s: 0,
        user_fee_increase: fee,
        allow_signing_with_any_security_level: false,
        allow_signing_with_any_purpose: false,
        wait_timeout_ms: 0,
        skip_state_before_block,
    })
}

fn check_slot(env: &mut JNIEnv, slot: &JObjectArray) -> Result<(), &'static str> {
    if slot.is_null() || !matches!(env.get_array_length(slot), Ok(1)) {
        let _ = env.exception_clear();
        return Err("Expected one batch error slot");
    }
    Ok(())
}

fn inputs(
    env: &mut JNIEnv,
    handles: &[jlong],
    id: &JByteArray,
    json: &JString,
    fee: jint,
    slot: &JObjectArray,
) -> Option<([u8; 32], CString, u16)> {
    let fee = checked_fee(handles, fee)
        .map_err(|e| throw_sdk_exception(env, 1, e))
        .ok()?;
    check_slot(env, slot)
        .map_err(|e| throw_sdk_exception(env, 1, e))
        .ok()?;
    let id = read_32(env, id, "identityId")?;
    let json = read_jcstring(env, json)
        .map_err(|e| {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("Invalid batch items: {e}"));
        })
        .ok()?;
    Some((id, json, fee))
}

/// # Safety
/// The caller keeps the SDK, identity public key and signer handles alive
/// until the synchronous FFI call returns.
#[no_mangle]
pub unsafe extern "system" fn Java_org_dashfoundation_dashsdk_ffi_BatchNative_executeSdk(
    mut env: JNIEnv,
    _this: JObject,
    sdk: jlong,
    owner: JByteArray,
    items: JString,
    key: jlong,
    signer: jlong,
    fee: jint,
    prove_state_before_block: jboolean,
    slot: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some((id, json, fee)) = inputs(env, &[sdk, key, signer], &owner, &items, fee, &slot)
        else {
            return ptr::null_mut();
        };
        let settings = sdk_put_settings(fee, prove_state_before_block);
        let mut error = Output::new(dash_sdk_string_free);
        let mut result = dash_sdk_batch_execute(
            sdk as *mut SDKHandle,
            id.as_ptr(),
            json.as_ptr(),
            key as *const IdentityPublicKeyHandle,
            signer as *const SignerHandle,
            settings.as_ref().map_or(ptr::null(), ptr::from_ref),
            &mut error.value,
        );
        let result = SdkResult(&mut result);
        if let Some(failure) = result.0.error.as_ref() {
            if error.deliver_error(env, &slot) {
                throw_sdk_error(env, failure);
            }
            return ptr::null_mut();
        }
        submitted_outcome(env, result.0.data.cast())
    })
}

/// # Safety
/// The caller keeps the wallet and signer handles alive through the call.
#[no_mangle]
pub unsafe extern "system" fn Java_org_dashfoundation_dashsdk_ffi_BatchNative_executeWallet(
    mut env: JNIEnv,
    _this: JObject,
    wallet: jlong,
    identity: JByteArray,
    items: JString,
    fee: jint,
    signer: jlong,
    slot: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some((id, json, fee)) = inputs(env, &[wallet, signer], &identity, &items, fee, &slot)
        else {
            return ptr::null_mut();
        };
        let mut output = Output::new(platform_wallet_string_free);
        let mut error = Output::new(platform_wallet_string_free);
        // PlatformWalletFFIResult frees its own message on drop.
        let result = platform_wallet_batch_execute(
            wallet as u64,
            id.as_ptr(),
            json.as_ptr(),
            fee,
            signer as *mut SignerHandle,
            &mut output.value,
            &mut error.value,
        );
        if threw_wallet_failure(env, &result, &error, &slot) {
            return ptr::null_mut();
        }
        submitted_outcome(env, output.value)
    })
}

/// Whether the wallet call failed. Its envelope is then in `slot` and its failure is thrown.
fn threw_wallet_failure(
    env: &mut JNIEnv,
    result: &PlatformWalletFFIResult,
    error: &Output,
    slot: &JObjectArray,
) -> bool {
    if result.code == PlatformWalletFFIResultCode::Success {
        return false;
    }
    if error.deliver_error(env, slot) {
        throw_pwffi_result(env, result);
    }
    true
}

/// # Safety
/// The caller keeps the wallet live until the call returns.
#[no_mangle]
pub unsafe extern "system" fn Java_org_dashfoundation_dashsdk_ffi_BatchNative_listPendingBatches(
    mut env: JNIEnv,
    _this: JObject,
    wallet: jlong,
    identity: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_32(env, &identity, "identityId") else {
            return ptr::null_mut();
        };
        let mut output = Output::new(platform_wallet_string_free);
        let result =
            platform_wallet_batch_list_pending(wallet as u64, id.as_ptr(), &mut output.value);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        // Listing is a read. A conversion failure carries no payment class.
        let Ok(Some(json)) = output.text() else {
            throw_sdk_exception(env, 4, "Cannot read the pending batch list");
            return ptr::null_mut();
        };
        env.new_string(json)
            .map(|string| string.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

fn recovery_inputs(
    env: &mut JNIEnv,
    identity: &JByteArray,
    intent: &JByteArray,
    slot: &JObjectArray,
) -> Result<([u8; 32], [u8; 32]), String> {
    check_slot(env, slot)?;
    let id = try_read_32(env, identity, "identityId")?;
    let intent = try_read_32(env, intent, "intentId")?;
    Ok((id, intent))
}

/// # Safety
/// The caller keeps the wallet live until the call returns.
#[no_mangle]
pub unsafe extern "system" fn Java_org_dashfoundation_dashsdk_ffi_BatchNative_resolvePendingBatch(
    mut env: JNIEnv,
    _this: JObject,
    wallet: jlong,
    identity: JByteArray,
    intent: JByteArray,
    slot: JObjectArray,
) -> jstring {
    recover_batch(
        &mut env,
        identity,
        intent,
        slot,
        |id, intent, output, error| {
            platform_wallet_batch_resolve_pending(wallet as u64, id, intent, output, error)
        },
    )
}

/// # Safety
/// The caller keeps the wallet live until the call returns.
#[no_mangle]
pub unsafe extern "system" fn Java_org_dashfoundation_dashsdk_ffi_BatchNative_retryPendingBatch(
    mut env: JNIEnv,
    _this: JObject,
    wallet: jlong,
    identity: JByteArray,
    intent: JByteArray,
    slot: JObjectArray,
) -> jstring {
    recover_batch(&mut env, identity, intent, slot, |id, intent, output, _| {
        platform_wallet_batch_retry_pending(wallet as u64, id, intent, output)
    })
}

fn recover_batch(
    env: &mut JNIEnv,
    identity: JByteArray,
    intent: JByteArray,
    slot: JObjectArray,
    call: impl FnOnce(
        *const u8,
        *const u8,
        *mut *mut c_char,
        *mut *mut c_char,
    ) -> PlatformWalletFFIResult,
) -> jstring {
    // A panic before or after FFI must also keep the original payment's class.
    catch_unwind(AssertUnwindSafe(|| {
        let (id, intent) = match recovery_inputs(env, &identity, &intent, &slot) {
            Ok(ids) => ids,
            Err(message) => {
                throw_recovery_input_error(env, &message);
                return ptr::null_mut();
            }
        };
        let mut output = Output::new(platform_wallet_string_free);
        let mut error = Output::new(platform_wallet_string_free);
        let result = call(
            id.as_ptr(),
            intent.as_ptr(),
            &mut output.value,
            &mut error.value,
        );
        if threw_wallet_failure(env, &result, &error, &slot) {
            return ptr::null_mut();
        }
        match output.text() {
            Ok(Some(json)) => paid_jstring(env, json),
            _ => handback_failed(env),
        }
    }))
    .unwrap_or_else(|_| handback_failed(env))
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_wallet_ffi::PlatformWalletFFIPaymentDelivery;
    use rs_sdk_ffi::{batch_items_from_json, DashSDKError, DashSDKErrorCode};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn should_leave_recovery_outputs_empty_for_an_unknown_wallet() {
        let id = [0; 32];
        let mut output = Output::new(platform_wallet_string_free);
        let mut error = Output::new(platform_wallet_string_free);
        unsafe {
            let list = platform_wallet_batch_list_pending(u64::MAX, id.as_ptr(), &mut output.value);
            assert_eq!(list.code, PlatformWalletFFIResultCode::NotFound);
            assert_eq!(
                list.payment_delivery,
                PlatformWalletFFIPaymentDelivery::Unknown
            );
            assert_eq!(output.text(), Ok(None));
            let resolve = platform_wallet_batch_resolve_pending(
                u64::MAX,
                id.as_ptr(),
                id.as_ptr(),
                &mut output.value,
                &mut error.value,
            );
            assert_eq!(resolve.code, PlatformWalletFFIResultCode::NotFound);
            assert_eq!(
                resolve.payment_delivery,
                PlatformWalletFFIPaymentDelivery::MaybeSent
            );
            assert!(!resolve.retryable);
            assert_eq!(output.text(), Ok(None));
            assert_eq!(error.text(), Ok(None));
        }
    }

    #[test]
    fn should_free_sdk_success_and_failure_on_scope_exit() {
        let json = CString::new("{}").unwrap().into_raw();
        let mut success = DashSDKResult::success_string(json);
        let mut failure = DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::Timeout,
            "timeout".to_owned(),
        ));
        {
            let _success = SdkResult(&mut success);
            let _failure = SdkResult(&mut failure);
        }
        assert!(success.data.is_null());
        assert!(failure.error.is_null());
    }

    #[test]
    fn should_accept_the_kotlin_item_list_in_the_ffi_parser() {
        let json = include_str!("../../kotlin-sdk/sdk/src/test/resources/golden/batch_items.json");
        assert_eq!(batch_items_from_json(json).unwrap().len(), 18);
    }

    #[test]
    fn should_pass_no_settings_unless_the_fee_or_the_state_before_the_block_differs() {
        use jni::sys::JNI_TRUE;
        assert!(sdk_put_settings(0, JNI_TRUE).is_none());
        let skipped = sdk_put_settings(0, JNI_FALSE).expect("a setting differs");
        assert!(skipped.skip_state_before_block);
        assert_eq!(skipped.user_fee_increase, 0);
        let fee = sdk_put_settings(7, JNI_TRUE).expect("a setting differs");
        assert!(!fee.skip_state_before_block);
        assert_eq!(fee.user_fee_increase, 7);
    }

    #[test]
    fn should_reject_null_handles_and_out_of_range_fees_before_calling_ffi() {
        for handles in [[0, 2, 3], [1, 0, 3], [1, 2, 0]] {
            assert!(checked_fee(&handles, 0).is_err());
        }
        assert!(checked_fee(&[1, 2], -1).is_err());
        assert!(checked_fee(&[1, 2], 65536).is_err());
        assert_eq!(checked_fee(&[1, 2], 65535), Ok(u16::MAX));
    }

    #[test]
    fn should_read_output_as_utf8_and_free_each_non_null_string_once() {
        static FREES: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn release(value: *mut c_char) {
            FREES.fetch_add(1, Ordering::SeqCst);
            platform_wallet_string_free(value);
        }
        for json in [
            r#"{"error":null,"intent":{"state":{"type":"unresolved","tag":0}}}"#,
            r#"{"error":{"type":"refused","tag":1},"intent":null}"#,
        ] {
            let mut error = Output::new(release);
            let output = Output::new(release);
            error.value = CString::new(json).unwrap().into_raw();
            assert_eq!(error.text(), Ok(Some(json)));
            assert_eq!(output.text(), Ok(None));
        }
        {
            let mut invalid = Output::new(release);
            invalid.value = CString::new(vec![0xff]).unwrap().into_raw();
            assert!(invalid.text().is_err());
        }
        assert_eq!(FREES.load(Ordering::SeqCst), 3);
    }
}
