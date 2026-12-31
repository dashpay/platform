//! JNI bridge for shielding Platform credits (Type 15) from the wallet's own
//! post-quantum (P2PQKH) addresses as well as its P2PKH ones: the preflight
//! (`platform_wallet_manager_shielded_shield_preflight_with_p2pqkh`) and the
//! shield (`platform_wallet_manager_shielded_shield_with_mnemonic_resolver`
//! and its fee-limited form).
//!
//! Which addresses pay, the fee reserve, whether the mnemonic is needed and
//! the signing for the P2PQKH addresses are all `platform-wallet`'s. This
//! module narrows the JVM values to the FFI widths and copies the results.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.ShieldP2pqkhNative`.
//! The whole module compiles only under the `shielded` cargo feature.

#![allow(clippy::missing_safety_doc)]
#![cfg(feature = "shielded")]

use crate::dpns_marketplace::read_id32;
use crate::platform_address_amounts::{
    json_long, non_negative_u32, non_negative_u64, preflight_message, serialize_to_jstring,
};
use crate::platform_address_p2pqkh::signers;
use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
use crate::wait_result::WaitResultOut;
use jni::objects::{JByteArray, JClass};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_FALSE};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::shielded_send::{
    platform_wallet_manager_shielded_shield_preflight_with_p2pqkh,
    platform_wallet_manager_shielded_shield_with_mnemonic_resolver,
    platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver_with_wait_result,
};
use platform_wallet_ffi::shielded_types::ShieldedShieldPreflightFFI;
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};
use serde::Serialize;
use std::ptr;

/// The shield preflight as Kotlin's `ShieldedShieldPreflight` reads it.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ShieldPreflightJson {
    can_shield: bool,
    account_balance_credits: i64,
    usable_balance_credits: i64,
    fee_reserve_credits: i64,
    max_shieldable_credits: i64,
    /// Why the account cannot shield; null when it can.
    reason: Option<String>,
}

fn shield_preflight_json(
    preflight: &ShieldedShieldPreflightFFI,
    message: Option<String>,
) -> Result<ShieldPreflightJson, String> {
    Ok(ShieldPreflightJson {
        can_shield: preflight.can_shield,
        account_balance_credits: json_long(
            preflight.account_balance_credits,
            "accountBalanceCredits",
        )?,
        usable_balance_credits: json_long(
            preflight.usable_balance_credits,
            "usableBalanceCredits",
        )?,
        fee_reserve_credits: json_long(preflight.fee_reserve_credits, "feeReserveCredits")?,
        max_shieldable_credits: json_long(
            preflight.max_shieldable_credits,
            "maxShieldableCredits",
        )?,
        reason: message.filter(|text| !preflight.can_shield && !text.is_empty()),
    })
}

/// `ShieldP2pqkhNative.preflight(managerHandle, walletId, paymentAccount):
/// String`: what [`shield`] can shield from the cached balances of
/// `paymentAccount`, as the JSON of [`ShieldPreflightJson`]. No mnemonic is
/// read and nothing is signed.
///
/// [`shield`]: Java_org_dashfoundation_dashsdk_ffi_ShieldP2pqkhNative_shield
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldP2pqkhNative_preflight(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    payment_account: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(account) = non_negative_u32(env, payment_account, "paymentAccount") else {
            return ptr::null_mut();
        };
        let mut out = ShieldedShieldPreflightFFI {
            can_shield: false,
            account_balance_credits: 0,
            usable_balance_credits: 0,
            fee_reserve_credits: 0,
            max_shieldable_credits: 0,
        };
        let result = unsafe {
            platform_wallet_manager_shielded_shield_preflight_with_p2pqkh(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                account,
                &mut out,
            )
        };
        let Some(message) = preflight_message(env, result) else {
            return ptr::null_mut();
        };
        serialize_to_jstring(env, shield_preflight_json(&out, message))
    })
}

/// `ShieldP2pqkhNative.shield(managerHandle, walletId, shieldedAccount,
/// paymentAccount, amount, hasMaxFeeCredits, maxFeeCredits, signerHandle,
/// resolverHandle)`: shield `amount` credits of `paymentAccount` into the
/// wallet's own pool. With `hasMaxFeeCredits` the shield is refused, before
/// anything is signed, when it would keep more than `maxFeeCredits` for its
/// fee.
///
/// `signerHandle` signs for the P2PKH addresses; Rust reads the mnemonic
/// through `resolverHandle` only when a P2PQKH address may be spent from.
/// Both handles stay the caller's. Blocks for the ~30s Halo 2 proof.
///
/// With a fee limit it calls the `_with_wait_result` form and returns the
/// write's evidence JSON when `wantWaitResult` is set and the wallet wrote it,
/// null otherwise. Without one it calls the plain form, whose evidence form
/// waits on the bridging rule, so `wantWaitResult` without a fee limit is
/// refused (code 1) before anything is signed.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldP2pqkhNative_shield(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    shielded_account: jint,
    payment_account: jint,
    amount: jlong,
    has_max_fee_credits: jboolean,
    max_fee_credits: jlong,
    signer_handle: jlong,
    resolver_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(shielded_account) = non_negative_u32(env, shielded_account, "shieldedAccount")
        else {
            return ptr::null_mut();
        };
        let Some(payment_account) = non_negative_u32(env, payment_account, "paymentAccount") else {
            return ptr::null_mut();
        };
        let Some(amount) = non_negative_u64(env, amount, "amount") else {
            return ptr::null_mut();
        };
        let fee_limit = if has_max_fee_credits == JNI_FALSE {
            if want_wait_result != JNI_FALSE {
                throw_sdk_exception(
                    env,
                    1,
                    "wantWaitResult needs maxFeeCredits: the evidence form of the shield without a fee limit is not bridged",
                );
                return ptr::null_mut();
            }
            ShieldFeeLimit::None
        } else {
            // A negative limit is refused, never read as a huge one.
            match non_negative_u64(env, max_fee_credits, "maxFeeCredits") {
                Some(credits) => ShieldFeeLimit::Credits {
                    credits,
                    want_wait_result,
                },
                None => return ptr::null_mut(),
            }
        };
        if !signers(env, signer_handle, resolver_handle) {
            return ptr::null_mut();
        }
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            match fee_limit {
                ShieldFeeLimit::Credits {
                    credits,
                    want_wait_result,
                } => {
                    platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver_with_wait_result(
                        manager_handle as Handle,
                        wallet_id.as_ptr(),
                        shielded_account,
                        payment_account,
                        amount,
                        credits,
                        signer_handle as *const SignerHandle,
                        resolver_handle as *mut MnemonicResolverHandle,
                        evidence.slot(want_wait_result),
                    )
                }
                ShieldFeeLimit::None => platform_wallet_manager_shielded_shield_with_mnemonic_resolver(
                    manager_handle as Handle,
                    wallet_id.as_ptr(),
                    shielded_account,
                    payment_account,
                    amount,
                    signer_handle as *const SignerHandle,
                    resolver_handle as *mut MnemonicResolverHandle,
                ),
            }
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

/// The fee limit of a shield from P2PQKH addresses, and where its evidence
/// goes. Only the shield within a fee limit can ask for the evidence: the
/// shield without one calls the plain C form, whose evidence form waits on
/// the bridging rule, so it has no flag to ignore.
enum ShieldFeeLimit {
    None,
    Credits {
        credits: u64,
        want_wait_result: jboolean,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preflight(can_shield: bool) -> ShieldedShieldPreflightFFI {
        ShieldedShieldPreflightFFI {
            can_shield,
            account_balance_credits: 100,
            usable_balance_credits: 90,
            fee_reserve_credits: 20,
            max_shieldable_credits: 70,
        }
    }

    #[test]
    fn should_name_the_preflight_fields_kotlin_reads() {
        let json = shield_preflight_json(&preflight(true), None).expect("fits");
        assert_eq!(
            serde_json::to_string(&json).expect("serializable"),
            "{\"canShield\":true,\"accountBalanceCredits\":100,\"usableBalanceCredits\":90,\
             \"feeReserveCredits\":20,\"maxShieldableCredits\":70,\"reason\":null}"
        );
    }

    #[test]
    fn should_give_a_reason_only_when_the_account_cannot_shield() {
        let reason = |can_shield, message: &str| {
            shield_preflight_json(&preflight(can_shield), Some(message.into()))
                .expect("fits")
                .reason
        };
        assert_eq!(reason(false, "too little"), Some("too little".to_string()));
        assert_eq!(reason(false, ""), None);
        assert_eq!(reason(true, "note"), None);
    }

    #[test]
    fn should_refuse_a_figure_kotlin_can_not_hold() {
        let mut huge = preflight(true);
        huge.max_shieldable_credits = u64::MAX;
        let refusal = shield_preflight_json(&huge, None).expect_err("past Long.MAX_VALUE");
        assert!(refusal.contains("maxShieldableCredits"), "{refusal}");
    }
}
