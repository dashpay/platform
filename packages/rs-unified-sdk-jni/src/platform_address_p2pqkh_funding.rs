//! JNI bridge for paying an identity from the wallet's own post-quantum
//! (P2PQKH) Platform addresses as well as its P2PKH ones: the top-up
//! (`platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver`)
//! and the registration
//! (`platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver`).
//!
//! Which addresses pay, the fee, whether the mnemonic is needed and the
//! signing for the P2PQKH addresses are all `platform-wallet`'s. This module
//! narrows the JVM values to the FFI widths and copies the results.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.P2pqkhFundingNative`.

#![allow(clippy::missing_safety_doc)]

use crate::dpns_marketplace::read_id32;
use crate::platform_address_amounts::{non_negative_u32, non_negative_u64};
use crate::platform_address_p2pqkh::signers;
use crate::pubkey_rows::decode_registration_pubkeys_blob;
use crate::support::{guard, paid_byte_array, take_pwffi_error};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray};
use jni::sys::{jbyteArray, jint, jlong};
use jni::JNIEnv;
use platform_wallet_ffi::error::platform_wallet_ffi_result_free;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_registration_with_signer::IdentityPubkeyFFI;
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};
use std::ptr;

/// `P2pqkhFundingNative.topUpIdentity(walletHandle, identityId,
/// accountIndex, amountCredits, feeReserveCredits, signerHandle,
/// resolverHandle): Long`: top up an identity, whoever owns it, by exactly
/// `amountCredits` from the addresses of `accountIndex`. Returns the
/// identity's new balance.
///
/// `signerHandle` signs for the P2PKH addresses; Rust reads the mnemonic
/// through `resolverHandle` only when a P2PQKH address may be spent from.
/// Both handles stay the caller's.
///
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhFundingNative_topUpIdentity(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    account_index: jint,
    amount_credits: jlong,
    fee_reserve_credits: jlong,
    signer_handle: jlong,
    resolver_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return 0;
        };
        let Some(amount) = non_negative_u64(env, amount_credits, "amountCredits") else {
            return 0;
        };
        let Some(fee_reserve) = non_negative_u64(env, fee_reserve_credits, "feeReserveCredits")
        else {
            return 0;
        };
        if !signers(env, signer_handle, resolver_handle) {
            return 0;
        }
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };
        let mut new_balance: u64 = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result(
                wallet_handle as Handle,
                &id,
                account,
                amount,
                fee_reserve,
                signer_handle as *mut SignerHandle,
                resolver_handle as *mut MnemonicResolverHandle,
                &mut new_balance,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        evidence.deliver(env, &wait_result_out);
        // The top-up is paid: its balance is handed back as its bit pattern,
        // never refused.
        new_balance as jlong
    })
}

/// `P2pqkhFundingNative.registerIdentity(walletHandle, identityIndex,
/// pubkeysBlob, signerHandle, resolverHandle, accountIndex, amountCredits):
/// ByteArray`: register an identity that is created holding `amountCredits`,
/// paid from the addresses of `accountIndex`. Returns its 32-byte id; the
/// `ManagedIdentity` handle the FFI produces is destroyed here.
///
/// `pubkeysBlob` and `signerHandle` are as for
/// `IdentityNative.registerIdentityFromAddressesAuto` (the one signer serves
/// the identity keys and the P2PKH addresses); `resolverHandle` as for
/// [`topUpIdentity`].
///
/// `waitResultOut` as for [`topUpIdentity`].
///
/// [`topUpIdentity`]: Java_org_dashfoundation_dashsdk_ffi_P2pqkhFundingNative_topUpIdentity
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhFundingNative_registerIdentity(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_index: jint,
    pubkeys_blob: JByteArray,
    signer_handle: jlong,
    resolver_handle: jlong,
    account_index: jint,
    amount_credits: jlong,
    wait_result_out: JObjectArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(identity_index) = non_negative_u32(env, identity_index, "identityIndex") else {
            return ptr::null_mut();
        };
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Some(amount) = non_negative_u64(env, amount_credits, "amountCredits") else {
            return ptr::null_mut();
        };
        if !signers(env, signer_handle, resolver_handle) {
            return ptr::null_mut();
        }
        let Some(decoded) = decode_registration_pubkeys_blob(env, &pubkeys_blob) else {
            return ptr::null_mut();
        };
        let rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };

        let mut identity_id = [0u8; 32];
        let mut managed: Handle = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result(
                wallet_handle as Handle,
                identity_index,
                rows.as_ptr(),
                rows.len(),
                signer_handle as *mut SignerHandle,
                signer_handle as *mut SignerHandle,
                resolver_handle as *mut MnemonicResolverHandle,
                account,
                amount,
                &mut identity_id,
                &mut managed,
                evidence.slot(wanted),
            )
        };
        // `decoded` and `rows` own the buffers the pointers name; they stay in
        // scope through the call above.
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if managed != 0 {
            let mut destroyed = unsafe { platform_wallet_ffi::managed_identity_destroy(managed) };
            unsafe { platform_wallet_ffi_result_free(&mut destroyed) };
        }
        // A failed id allocation leaves the handback failure pending, and
        // `deliver` then hands back nothing.
        let identity_id = paid_byte_array(env, &identity_id);
        evidence.deliver(env, &wait_result_out);
        identity_id
    })
}
