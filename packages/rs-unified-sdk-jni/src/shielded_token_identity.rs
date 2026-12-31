//! JNI bridge for the token shielded pool operations an identity signs and
//! pays for: the deposits into a token's pool (shield from the identity's
//! token balance, buy into the pool, mint into the pool) and the spends of
//! the wallet's notes there with the fee paid by an identity (transfer,
//! unshield, burn).
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.ShieldedTokenIdentityNative`,
//! driven by the `PlatformWalletManager.shieldedToken*FromIdentity`
//! extension functions. Swift counterpart: the same names in
//! `PlatformWalletManagerShieldedSync.swift`.
//!
//! Each export is one call into `platform_wallet_ffi`
//! (`shielded_token_deposit` and `shielded_token_identity_spend`). Nothing
//! is decided here: the wallet checks that the network serves the
//! transition, that the token has a pool, which notes are spent, which key
//! signs, whether the identity holds the credits for the fee, and requests
//! the shielded sync that looks for the result. A JVM value the C type
//! cannot hold (a negative account, a token position outside `u16`) throws
//! code 1 (`InvalidParameter`) before any call; the unsigned 64-bit amounts
//! cross as their two's-complement `long`.
//!
//! Each export calls the `_with_wait_result` form. The ones that return
//! nothing take `wantWaitResult` and return the write's evidence JSON when it
//! is set and the wallet wrote it, null otherwise; the shield keeps its
//! balance and takes `waitResultOut`, null or a `String?[1]` that receives the
//! evidence on success.
//!
//! The whole module compiles only under the `shielded` cargo feature.

#![allow(clippy::missing_safety_doc)]
#![cfg(feature = "shielded")]

use crate::decision_proposals::{c_ptr, read_optional_cstring};
use crate::shielded_token_pools::{read_account, read_raw_43};
use crate::shielded_token_purchase::{read_id32, read_token_position};
use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::shielded_token_deposit::{
    platform_wallet_manager_shielded_token_mint_to_pool_from_identity_with_wait_result,
    platform_wallet_manager_shielded_token_purchase_to_pool_from_identity_with_wait_result,
    platform_wallet_manager_shielded_token_shield_from_identity_with_wait_result,
};
use platform_wallet_ffi::shielded_token_identity_spend::{
    platform_wallet_manager_shielded_token_burn_from_pool_from_identity_with_wait_result,
    platform_wallet_manager_shielded_token_transfer_from_identity_with_wait_result,
    platform_wallet_manager_shielded_token_unshield_from_identity_with_wait_result,
};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};
use std::ptr;

/// Returned by the shield export after it threw. Not a balance: Kotlin never
/// reads it, as the pending exception is thrown first.
const BALANCE_ON_ERROR: jlong = 0;

/// The identity signer handle as the FFI takes it; throws and returns `None`
/// for 0, which is no signer.
fn read_signer(env: &mut JNIEnv, signer_handle: jlong) -> Option<*const SignerHandle> {
    if signer_handle == 0 {
        throw_sdk_exception(env, 1, "identitySignerHandle must not be 0");
        return None;
    }
    Some(signer_handle as *const SignerHandle)
}

/// Send `amount` of the token at `tokenPosition` of `dataContractId` from
/// the notes of `account` to the Orchard address `recipientRaw43` in that
/// token's shielded pool, the fee paid in credits by `identityId`: bridges
/// `platform_wallet_manager_shielded_token_transfer_from_identity_with_wait_result`.
///
/// `resolverHandle` supplies the spend authority over the notes;
/// `identitySignerHandle` signs the batch with the identity's key.
/// Returning without an exception means the spent notes' nullifiers were
/// proved spent; the spend-unconfirmed error means it may have reached a
/// node and must not be repeated before the reserved amount settled.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldedTokenIdentityNative_transferFromIdentityV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    identity_id: JByteArray,
    data_contract_id: JByteArray,
    token_position: jint,
    recipient_raw_43: JByteArray,
    amount: jlong,
    identity_signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = read_account(env, account) else {
            return ptr::null_mut();
        };
        let Some(position) = read_token_position(env, token_position) else {
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &data_contract_id, "dataContractId") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_raw_43(env, &recipient_raw_43, "recipientRaw43") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, identity_signer_handle) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_shielded_token_transfer_from_identity_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account,
                identity.as_ptr(),
                contract.as_ptr(),
                position,
                recipient.as_ptr(),
                amount as u64,
                signer,
                evidence.slot(want_wait_result),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

/// Move `amount` of the token at `tokenPosition` of `dataContractId` from
/// the notes of `account` into the token balance of `recipientIdentityId`,
/// the fee paid in credits by `identityId`: bridges
/// `platform_wallet_manager_shielded_token_unshield_from_identity_with_wait_result`. Results
/// and errors as for `transferFromIdentityV2`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldedTokenIdentityNative_unshieldFromIdentityV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    identity_id: JByteArray,
    data_contract_id: JByteArray,
    token_position: jint,
    recipient_identity_id: JByteArray,
    amount: jlong,
    identity_signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = read_account(env, account) else {
            return ptr::null_mut();
        };
        let Some(position) = read_token_position(env, token_position) else {
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &data_contract_id, "dataContractId") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_id32(env, &recipient_identity_id, "recipientIdentityId") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, identity_signer_handle) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_shielded_token_unshield_from_identity_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account,
                identity.as_ptr(),
                contract.as_ptr(),
                position,
                recipient.as_ptr(),
                amount as u64,
                signer,
                evidence.slot(want_wait_result),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

/// Burn `amount` of the token at `tokenPosition` of `dataContractId` from
/// the notes of `account` in that token's shielded pool, the fee paid in
/// credits by `identityId`: bridges
/// `platform_wallet_manager_shielded_token_burn_from_pool_from_identity_with_wait_result`.
/// Results and errors as for `transferFromIdentityV2`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldedTokenIdentityNative_burnFromPoolFromIdentityV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    identity_id: JByteArray,
    data_contract_id: JByteArray,
    token_position: jint,
    amount: jlong,
    identity_signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = read_account(env, account) else {
            return ptr::null_mut();
        };
        let Some(position) = read_token_position(env, token_position) else {
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &data_contract_id, "dataContractId") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, identity_signer_handle) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_shielded_token_burn_from_pool_from_identity_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account,
                identity.as_ptr(),
                contract.as_ptr(),
                position,
                amount as u64,
                signer,
                evidence.slot(want_wait_result),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

/// Move `amount` of the token at `tokenPosition` of `dataContractId` from
/// `identityId`'s token balance into one note for `shieldedAccount`'s
/// default Orchard address in the token's shielded pool: bridges
/// `platform_wallet_manager_shielded_token_shield_from_identity_with_wait_result`.
/// Returns the identity's token balance the result proof shows, as the
/// two's-complement `long` of the unsigned value, and puts the write's evidence
/// into `waitResultOut` on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldedTokenIdentityNative_shieldFromIdentityV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    shielded_account: jint,
    identity_id: JByteArray,
    data_contract_id: JByteArray,
    token_position: jint,
    amount: jlong,
    identity_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, BALANCE_ON_ERROR, |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return BALANCE_ON_ERROR;
        };
        let Some(account) = read_account(env, shielded_account) else {
            return BALANCE_ON_ERROR;
        };
        let Some(position) = read_token_position(env, token_position) else {
            return BALANCE_ON_ERROR;
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return BALANCE_ON_ERROR;
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return BALANCE_ON_ERROR;
        };
        let Some(contract) = read_id32(env, &data_contract_id, "dataContractId") else {
            return BALANCE_ON_ERROR;
        };
        let Some(signer) = read_signer(env, identity_signer_handle) else {
            return BALANCE_ON_ERROR;
        };
        let mut new_token_balance: u64 = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_shielded_token_shield_from_identity_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                account,
                identity.as_ptr(),
                contract.as_ptr(),
                position,
                amount as u64,
                signer,
                &mut new_token_balance,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return BALANCE_ON_ERROR;
        }
        evidence.deliver(env, &wait_result_out);
        new_token_balance as jlong
    })
}

/// Buy `tokenCount` of the token at `tokenPosition` of `dataContractId` with
/// `identityId`'s credits, at most `totalAgreedPrice`, into one note for
/// `shieldedAccount`'s default Orchard address in the token's shielded pool:
/// bridges `platform_wallet_manager_shielded_token_purchase_to_pool_from_identity_with_wait_result`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldedTokenIdentityNative_purchaseToPoolFromIdentityV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    shielded_account: jint,
    identity_id: JByteArray,
    data_contract_id: JByteArray,
    token_position: jint,
    token_count: jlong,
    total_agreed_price: jlong,
    identity_signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = read_account(env, shielded_account) else {
            return ptr::null_mut();
        };
        let Some(position) = read_token_position(env, token_position) else {
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &data_contract_id, "dataContractId") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, identity_signer_handle) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_shielded_token_purchase_to_pool_from_identity_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                account,
                identity.as_ptr(),
                contract.as_ptr(),
                position,
                token_count as u64,
                total_agreed_price as u64,
                signer,
                evidence.slot(want_wait_result),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
    })
}

/// Mint `amount` of the token at `tokenPosition` of `dataContractId`, signed
/// by `identityId`, into one note for `shieldedAccount`'s default Orchard
/// address in the token's shielded pool: bridges
/// `platform_wallet_manager_shielded_token_mint_to_pool_from_identity_with_wait_result`.
/// `publicNote` is null for none.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldedTokenIdentityNative_mintToPoolFromIdentityV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    shielded_account: jint,
    identity_id: JByteArray,
    data_contract_id: JByteArray,
    token_position: jint,
    amount: jlong,
    public_note: JString,
    identity_signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = read_account(env, shielded_account) else {
            return ptr::null_mut();
        };
        let Some(position) = read_token_position(env, token_position) else {
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &data_contract_id, "dataContractId") else {
            return ptr::null_mut();
        };
        let Some(note) = read_optional_cstring(env, &public_note, "publicNote") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, identity_signer_handle) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_shielded_token_mint_to_pool_from_identity_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                account,
                identity.as_ptr(),
                contract.as_ptr(),
                position,
                amount as u64,
                c_ptr(&note),
                signer,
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
    use crate::decision_proposals::tests::kotlin_signature_in;

    const SHIELDED_TOKEN_IDENTITY_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ShieldedTokenIdentityNative.kt"
    ));

    fn kotlin_signature(name: &str) -> (Vec<String>, String) {
        kotlin_signature_in(SHIELDED_TOKEN_IDENTITY_NATIVE_KT, name)
    }

    fn types(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    /// JNI binds an export by its name alone: a Kotlin declaration whose
    /// parameters drifted from the export's would hand it the wrong JVM
    /// values at run time, which only an instrumented test would catch.
    #[test]
    fn should_declare_the_spends_as_the_exports_take_them() {
        let spend_head = [
            "Long",      // manager_handle
            "ByteArray", // wallet_id
            "Long",      // resolver_handle
            "Int",       // account
            "ByteArray", // identity_id
            "ByteArray", // data_contract_id
            "Int",       // token_position
        ];
        let mut transfer = spend_head.to_vec();
        // recipient, amount, signer, the evidence flag
        transfer.extend(["ByteArray", "Long", "Long", "Boolean"]);
        assert_eq!(
            kotlin_signature("transferFromIdentityV2"),
            (types(&transfer), "String?".to_string())
        );
        let mut unshield = spend_head.to_vec();
        // recipient identity, amount, signer, the evidence flag
        unshield.extend(["ByteArray", "Long", "Long", "Boolean"]);
        assert_eq!(
            kotlin_signature("unshieldFromIdentityV2"),
            (types(&unshield), "String?".to_string())
        );
        let mut burn = spend_head.to_vec();
        burn.extend(["Long", "Long", "Boolean"]); // amount, signer, the evidence flag
        assert_eq!(
            kotlin_signature("burnFromPoolFromIdentityV2"),
            (types(&burn), "String?".to_string())
        );
    }

    #[test]
    fn should_declare_the_deposits_as_the_exports_take_them() {
        let deposit_head = [
            "Long",      // manager_handle
            "ByteArray", // wallet_id
            "Int",       // shielded_account
            "ByteArray", // identity_id
            "ByteArray", // data_contract_id
            "Int",       // token_position
        ];
        let mut shield = deposit_head.to_vec();
        shield.extend(["Long", "Long", "Array<String?>?"]); // amount, signer, the evidence slot
        assert_eq!(
            kotlin_signature("shieldFromIdentityV2"),
            (types(&shield), "Long".to_string())
        );
        let mut purchase = deposit_head.to_vec();
        // count, price, signer, the evidence flag
        purchase.extend(["Long", "Long", "Long", "Boolean"]);
        assert_eq!(
            kotlin_signature("purchaseToPoolFromIdentityV2"),
            (types(&purchase), "String?".to_string())
        );
        let mut mint = deposit_head.to_vec();
        // amount, note, signer, the evidence flag
        mint.extend(["Long", "String?", "Long", "Boolean"]);
        assert_eq!(
            kotlin_signature("mintToPoolFromIdentityV2"),
            (types(&mint), "String?".to_string())
        );
    }
}
