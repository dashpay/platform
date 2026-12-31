//! JNI bridge for setting a tiered direct-purchase price schedule
//! (`platform_wallet_token_set_price_tiers_with_wait_result`).
//!
//! The tiers are sent as given: Platform validates the schedule, and the
//! one refusal before the broadcast (two tiers with the same minimum
//! amount) is the wallet's. This module reads the JVM arguments, narrows
//! each number to the FFI's width (refusing one that does not fit) and
//! calls the entry point.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.TokenPriceTiersNative`,
//! driven by `Tokens.setPriceTiers` (`tokens/TokenPriceTiers.kt`).

#![allow(clippy::missing_safety_doc)]

use crate::dpns_marketplace::read_id32;
use crate::narrow::{jint_u16, jint_u8};
use crate::support::{guard, read_jcstring, take_pwffi_error, throw_sdk_exception, JCStringError};
use crate::wait_result::WaitResultOut;
use jni::objects::{JByteArray, JClass, JLongArray, JString};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    platform_wallet_token_set_price_tiers_with_wait_result, TokenPriceTierFFI,
};
use rs_sdk_ffi::SignerHandle;
use std::ffi::CString;
use std::ptr;

/// Read a `long[]` whose entries are the raw bits of `u64` values.
fn read_u64s(env: &mut JNIEnv, arr: &JLongArray, field: &str) -> Option<Vec<u64>> {
    if arr.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} must not be null"));
        return None;
    }
    let Ok(len) = env.get_array_length(arr) else {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 1, &format!("{field} long[] was invalid"));
        return None;
    };
    let mut values = vec![0i64; usize::try_from(len).unwrap_or(0)];
    if env.get_long_array_region(arr, 0, &mut values).is_err() {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 1, &format!("{field} long[] was invalid"));
        return None;
    }
    Some(values.into_iter().map(|v| v as u64).collect())
}

/// Pair the two arrays into the rows the FFI reads, in the order given.
fn tier_rows(amounts: Vec<u64>, prices: Vec<u64>) -> Result<Vec<TokenPriceTierFFI>, String> {
    if amounts.len() != prices.len() {
        return Err(format!(
            "minimumAmounts has {} entries and pricesPerToken {}",
            amounts.len(),
            prices.len()
        ));
    }
    Ok(amounts
        .into_iter()
        .zip(prices)
        .map(|(amount, price)| TokenPriceTierFFI { amount, price })
        .collect())
}

/// `TokenPriceTiersNative.setPriceTiers(walletHandle, identityId,
/// tokenContractId, tokenPosition, minimumAmounts, pricesPerToken,
/// publicNote, groupInfoKind, groupInfoPosition, groupInfoActionId,
/// groupInfoActionIsProposer, signerHandle)`, over
/// `platform_wallet_token_set_price_tiers_with_wait_result`. `minimumAmounts[i]` and
/// `pricesPerToken[i]` are tier `i`, each the raw bits of a `u64`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenPriceTiersNative_setPriceTiers(
    mut env: JNIEnv,
    _class: JClass,
    wallet: jlong,
    identity_id: JByteArray,
    token_contract_id: JByteArray,
    token_position: jint,
    minimum_amounts: JLongArray,
    prices_per_token: JLongArray,
    public_note: JString,
    group_info_kind: jint,
    group_info_position: jint,
    group_info_action_id: JByteArray,
    group_info_action_is_proposer: jboolean,
    signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &token_contract_id, "tokenContractId") else {
            return ptr::null_mut();
        };
        let Some(token_position) = jint_u16(env, token_position, "tokenPosition") else {
            return ptr::null_mut();
        };
        let Some(amounts) = read_u64s(env, &minimum_amounts, "minimumAmounts") else {
            return ptr::null_mut();
        };
        let Some(prices) = read_u64s(env, &prices_per_token, "pricesPerToken") else {
            return ptr::null_mut();
        };
        let rows = match tier_rows(amounts, prices) {
            Ok(rows) => rows,
            Err(message) => {
                throw_sdk_exception(env, 1, &message);
                return ptr::null_mut();
            }
        };
        let note: Option<CString> = if public_note.is_null() {
            None
        } else {
            match read_jcstring(env, &public_note) {
                Ok(note) => Some(note),
                Err(JCStringError::InteriorNul) => {
                    throw_sdk_exception(env, 1, "publicNote contained an interior NUL");
                    return ptr::null_mut();
                }
                Err(e) => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 1, &format!("publicNote {e}"));
                    return ptr::null_mut();
                }
            }
        };
        let Some(group_info_kind) = jint_u8(env, group_info_kind, "groupInfoKind") else {
            return ptr::null_mut();
        };
        let Some(group_info_position) = jint_u16(env, group_info_position, "groupInfoPosition")
        else {
            return ptr::null_mut();
        };
        let action = if group_info_action_id.is_null() {
            None
        } else {
            let Some(action) = read_id32(env, &group_info_action_id, "groupInfoActionId") else {
                return ptr::null_mut();
            };
            Some(action)
        };
        if signer_handle == 0 {
            throw_sdk_exception(env, 1, "signerHandle must not be 0");
            return ptr::null_mut();
        }
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_token_set_price_tiers_with_wait_result(
                wallet as Handle,
                identity.as_ptr(),
                contract.as_ptr(),
                token_position,
                if rows.is_empty() {
                    ptr::null()
                } else {
                    rows.as_ptr()
                },
                rows.len(),
                note.as_ref().map_or(ptr::null(), |n| n.as_ptr()),
                group_info_kind,
                group_info_position,
                action.as_ref().map_or(ptr::null(), |a| a.as_ptr()),
                group_info_action_is_proposer == JNI_TRUE,
                signer_handle as *mut SignerHandle,
                evidence.slot(want_wait_result),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_pair_tiers_in_the_order_given() {
        let rows = tier_rows(vec![10, 1, u64::MAX], vec![5, 7, 3]).expect("same length");
        let pairs: Vec<(u64, u64)> = rows.iter().map(|r| (r.amount, r.price)).collect();
        assert_eq!(pairs, vec![(10, 5), (1, 7), (u64::MAX, 3)]);
    }

    #[test]
    fn should_refuse_arrays_of_different_lengths() {
        assert!(tier_rows(vec![1, 2], vec![3]).is_err());
    }

    #[test]
    fn should_pass_an_empty_schedule_on_for_platform_to_judge() {
        assert!(tier_rows(vec![], vec![]).expect("empty").is_empty());
    }
}
