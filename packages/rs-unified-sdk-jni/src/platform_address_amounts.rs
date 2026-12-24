//! JNI bridge for the Platform address calls of a requested amount the
//! Swift SDK has: the wallet's total credits
//! (`platform_address_wallet_total_credits`), the preflight of a withdrawal
//! of an amount (`platform_address_wallet_preflight_withdrawal_amount`) and
//! that withdrawal (`platform_address_wallet_withdraw_amount_to_address`).
//!
//! Which addresses pay, the fee and the range of amounts are
//! `platform-wallet`'s. This module narrows the JVM values to the FFI widths
//! (refusing a negative one), runs the call against a transient
//! platform-address handle and copies the result.

#![allow(clippy::missing_safety_doc)]

use crate::dpns_marketplace::read_cstring;
use crate::support::{guard, take_pwffi_error, throw_pwffi_result, throw_sdk_exception};
use crate::wallet_manager::run_address_funding;
use jni::objects::{JClass, JString};
use jni::sys::{jbyteArray, jint, jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::WithdrawalAmountPreflightFFI;
use serde::Serialize;
use std::ffi::CStr;
use std::ptr;

/// Run `call` against a transient platform-address handle of the wallet
/// `wallet_handle` and destroy the handle afterwards, whatever `call` did.
/// A destroy failure is thrown only when nothing else was. `default` is the
/// value returned when the handle can not be opened.
pub(crate) fn with_address_wallet<T>(
    env: &mut JNIEnv,
    wallet_handle: jlong,
    default: T,
    call: impl FnOnce(&mut JNIEnv, Handle) -> T,
) -> T {
    let mut address_handle: Handle = 0;
    let result = unsafe {
        platform_wallet_ffi::platform_wallet_get_platform(
            wallet_handle as Handle,
            &mut address_handle,
        )
    };
    if take_pwffi_error(env, result) {
        return default;
    }
    let out = call(env, address_handle);
    let destroy_result =
        unsafe { platform_wallet_ffi::platform_address_wallet_destroy(address_handle) };
    if !env.exception_check().unwrap_or(false) {
        let _ = take_pwffi_error(env, destroy_result);
    } else {
        unsafe { platform_wallet_ffi_result_free(&mut { destroy_result }) };
    }
    out
}

/// A JVM `int` as the FFI's `u32`, refusing a negative one.
pub(crate) fn non_negative_u32(env: &mut JNIEnv, value: jint, field: &str) -> Option<u32> {
    match u32::try_from(value) {
        Ok(value) => Some(value),
        Err(_) => {
            throw_sdk_exception(env, 1, &format!("{field} must be non-negative"));
            None
        }
    }
}

/// A JVM `long` as the FFI's `u64`, refusing a negative one.
pub(crate) fn non_negative_u64(env: &mut JNIEnv, value: jlong, field: &str) -> Option<u64> {
    match u64::try_from(value) {
        Ok(value) => Some(value),
        Err(_) => {
            throw_sdk_exception(env, 1, &format!("{field} must be non-negative"));
            None
        }
    }
}

/// A `u64` Rust returned as a JVM `long`, refusing one past `Long.MAX_VALUE`
/// instead of wrapping it to a negative number. For reads only: nothing was
/// paid, so the refusal is an ordinary error.
pub(crate) fn read_u64_as_jlong(env: &mut JNIEnv, value: u64, field: &str) -> Option<jlong> {
    match jlong::try_from(value) {
        Ok(value) => Some(value),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("{field} {value} does not fit in a signed 64-bit value"),
            );
            None
        }
    }
}

/// `value` as a JSON number Kotlin reads with `getLong`, refusing one past
/// `Long.MAX_VALUE` rather than letting the reader wrap it.
pub(crate) fn json_long(value: u64, field: &str) -> Result<i64, String> {
    i64::try_from(value)
        .map_err(|_| format!("{field} {value} does not fit in a signed 64-bit value"))
}

/// The amount preflight as Kotlin decodes it. `minWithdrawable` and
/// `maxWithdrawable` are `null` where the FFI writes its `0` for "unknown";
/// `reason` is the success message Rust records when the amount can not be
/// withdrawn.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AmountPreflightJson {
    can_withdraw: bool,
    amount: i64,
    estimated_fee: i64,
    input_count: u32,
    min_withdrawable: Option<i64>,
    max_withdrawable: Option<i64>,
    reason: Option<String>,
}

pub(crate) fn amount_preflight_json(
    preflight: &WithdrawalAmountPreflightFFI,
    message: Option<String>,
) -> Result<AmountPreflightJson, String> {
    let bound = |value: u64, field: &str| -> Result<Option<i64>, String> {
        if value == 0 {
            Ok(None)
        } else {
            json_long(value, field).map(Some)
        }
    };
    Ok(AmountPreflightJson {
        can_withdraw: preflight.can_withdraw,
        amount: json_long(preflight.amount, "amount")?,
        estimated_fee: json_long(preflight.estimated_fee, "estimatedFee")?,
        input_count: preflight.input_count,
        min_withdrawable: bound(preflight.min_withdrawable, "minWithdrawable")?,
        max_withdrawable: bound(preflight.max_withdrawable, "maxWithdrawable")?,
        reason: if preflight.can_withdraw {
            None
        } else {
            message.filter(|text| !text.is_empty())
        },
    })
}

/// The success message of `result` (the reason a preflight records), copied,
/// and `result` freed. A non-Success result is thrown and `None` returned.
pub(crate) fn preflight_message(
    env: &mut JNIEnv,
    mut result: PlatformWalletFFIResult,
) -> Option<Option<String>> {
    if result.code != PlatformWalletFFIResultCode::Success {
        throw_pwffi_result(env, &result);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        return None;
    }
    let message = (!result.message.is_null()).then(|| unsafe {
        CStr::from_ptr(result.message)
            .to_string_lossy()
            .into_owned()
    });
    unsafe { platform_wallet_ffi_result_free(&mut result) };
    Some(message)
}

/// The JSON of `value` as a Java string, or `null` with an exception thrown.
pub(crate) fn serialize_to_jstring<T: Serialize>(
    env: &mut JNIEnv,
    value: Result<T, String>,
) -> jstring {
    let value = match value {
        Ok(value) => value,
        Err(message) => {
            throw_sdk_exception(env, 1, &message);
            return ptr::null_mut();
        }
    };
    match serde_json::to_string(&value) {
        Ok(json) => env
            .new_string(json)
            .map(|text| text.into_raw())
            .unwrap_or(ptr::null_mut()),
        Err(e) => {
            throw_sdk_exception(env, 99, &format!("could not encode the result: {e}"));
            ptr::null_mut()
        }
    }
}

/// `PlatformAddressAmountsNative.totalCredits(walletHandle): Long`: the
/// credits of every Platform address of the wallet, its P2PQKH ones
/// included, as the last sync left them.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PlatformAddressAmountsNative_totalCredits(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        with_address_wallet(env, wallet_handle, 0, |env, address_handle| {
            let mut credits: u64 = 0;
            let result = unsafe {
                platform_wallet_ffi::platform_address_wallet_total_credits(
                    address_handle,
                    &mut credits,
                )
            };
            if take_pwffi_error(env, result) {
                return 0;
            }
            read_u64_as_jlong(env, credits, "totalCredits").unwrap_or(0)
        })
    })
}

/// `PlatformAddressAmountsNative.preflightWithdrawalAmount(walletHandle,
/// accountIndex, amountCredits, coreFeePerByte): String`: the JSON of
/// [`AmountPreflightJson`]. An amount the account can not withdraw is a
/// result with `canWithdraw == false`, not an exception; only a structural
/// failure throws.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PlatformAddressAmountsNative_preflightWithdrawalAmount(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    amount_credits: jlong,
    core_fee_per_byte: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Some(amount) = non_negative_u64(env, amount_credits, "amountCredits") else {
            return ptr::null_mut();
        };
        let Some(fee) = non_negative_u32(env, core_fee_per_byte, "coreFeePerByte") else {
            return ptr::null_mut();
        };
        with_address_wallet(
            env,
            wallet_handle,
            ptr::null_mut(),
            |env, address_handle| {
                let mut out = WithdrawalAmountPreflightFFI {
                    can_withdraw: false,
                    amount: 0,
                    estimated_fee: 0,
                    input_count: 0,
                    min_withdrawable: 0,
                    max_withdrawable: 0,
                };
                let result = unsafe {
                    platform_wallet_ffi::platform_address_wallet_preflight_withdrawal_amount(
                        address_handle,
                        account,
                        amount,
                        fee,
                        &mut out,
                    )
                };
                let Some(message) = preflight_message(env, result) else {
                    return ptr::null_mut();
                };
                serialize_to_jstring(env, amount_preflight_json(&out, message))
            },
        )
    })
}

/// `PlatformAddressAmountsNative.withdrawAmount(walletHandle, accountIndex,
/// amountCredits, coreAddress, coreFeePerByte, signerHandle): ByteArray`:
/// withdraw exactly `amountCredits` to `coreAddress`, Rust choosing the
/// addresses. Returns the changeset blob `walletPlatformAddressWithdraw`
/// returns. An amount outside what the account can withdraw is refused by
/// Rust before anything is signed.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PlatformAddressAmountsNative_withdrawAmount(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    amount_credits: jlong,
    core_address: JString,
    core_fee_per_byte: jint,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Some(amount) = non_negative_u64(env, amount_credits, "amountCredits") else {
            return ptr::null_mut();
        };
        let Some(fee) = non_negative_u32(env, core_fee_per_byte, "coreFeePerByte") else {
            return ptr::null_mut();
        };
        let Some(address) = read_cstring(env, &core_address, "coreAddress") else {
            return ptr::null_mut();
        };
        if signer_handle == 0 {
            throw_sdk_exception(env, 1, "signerHandle must not be 0");
            return ptr::null_mut();
        }
        run_address_funding(env, wallet_handle, |address_handle, changeset| unsafe {
            platform_wallet_ffi::platform_address_wallet_withdraw_amount_to_address(
                address_handle,
                account,
                amount,
                address.as_ptr(),
                fee,
                signer_handle as *mut rs_sdk_ffi::SignerHandle,
                changeset,
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preflight(can_withdraw: bool, min: u64, max: u64) -> WithdrawalAmountPreflightFFI {
        WithdrawalAmountPreflightFFI {
            can_withdraw,
            amount: if can_withdraw { 500 } else { 0 },
            estimated_fee: if can_withdraw { 20 } else { 0 },
            input_count: if can_withdraw { 2 } else { 0 },
            min_withdrawable: min,
            max_withdrawable: max,
        }
    }

    #[test]
    fn should_read_a_zero_bound_as_unknown() {
        let json =
            amount_preflight_json(&preflight(false, 0, 0), Some("too much".into())).expect("fits");
        assert_eq!(json.min_withdrawable, None);
        assert_eq!(json.max_withdrawable, None);
        assert_eq!(json.reason.as_deref(), Some("too much"));
    }

    #[test]
    fn should_carry_the_bounds_and_no_reason_when_the_amount_can_be_withdrawn() {
        let json = amount_preflight_json(&preflight(true, 100, 900), Some("ignored".into()))
            .expect("fits");
        assert!(json.can_withdraw);
        assert_eq!(json.amount, 500);
        assert_eq!(json.input_count, 2);
        assert_eq!(json.min_withdrawable, Some(100));
        assert_eq!(json.max_withdrawable, Some(900));
        assert_eq!(json.reason, None);
    }

    #[test]
    fn should_refuse_a_figure_kotlin_can_not_hold() {
        let mut row = preflight(true, 100, 900);
        row.max_withdrawable = u64::MAX;
        assert!(amount_preflight_json(&row, None).is_err());
        assert_eq!(json_long(i64::MAX as u64, "x"), Ok(i64::MAX));
        assert!(json_long(i64::MAX as u64 + 1, "x").is_err());
    }

    #[test]
    fn should_name_the_fields_kotlin_reads() {
        let row = amount_preflight_json(&preflight(false, 0, 7), None).expect("fits");
        let text = serde_json::to_string(&row).expect("serializable");
        assert_eq!(
            text,
            "{\"canWithdraw\":false,\"amount\":0,\"estimatedFee\":0,\"inputCount\":0,\
             \"minWithdrawable\":null,\"maxWithdrawable\":7,\"reason\":null}"
        );
    }
}
