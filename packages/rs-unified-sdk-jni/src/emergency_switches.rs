//! JNI exports for emergency switches (protocol version 16): code-defined off switches for
//! single Platform features, flipped by the evonodes with a masternode vote. Each export
//! marshals ONE `dash_sdk_emergency_switch*` function of `rs-sdk-ffi` (the two reads and the
//! evonode vote): it reads the JVM arguments, calls the C function, copies the result into a
//! JVM value and frees every Rust allocation the result carried before returning.
//!
//! A `DashSDKResult` error throws `DashSDKException` through [`crate::results::take_error`].
//! An argument the JVM value cannot carry into the C type (a null required string, a byte
//! array of the wrong length, a number out of the C type's range) throws code 1
//! (`InvalidParameter`) before any C call; everything the C functions and Rust behind them
//! check (the switch name, who may vote) is left to them.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.EmergencySwitchesNative`.

use crate::decision_proposals::{
    read_bytes32, read_cstring, read_fixed_bytes, read_key32_zeroizing, string_or_null, to_unsigned,
};
use crate::results::take_error;
use crate::support::{guard, net_from_ord};
use crate::wait_result::WaitResultOut;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use rs_sdk_ffi::{
    dash_sdk_emergency_switch_flips_get,
    dash_sdk_emergency_switch_vote_with_signer_with_wait_result,
    dash_sdk_emergency_switch_vote_with_wait_result, dash_sdk_emergency_switches_get, SDKHandle,
    SignerHandle,
};
use std::ptr;

/// Where every emergency switch stands, as the JSON snapshot object
/// (`dash_sdk_emergency_switches_get`). Null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_EmergencySwitchesNative_getSwitches(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| unsafe {
        let result = dash_sdk_emergency_switches_get(sdk as *const SDKHandle);
        string_or_null(env, result)
    })
}

/// One page of the evonodes' flips of a switch, as a JSON array
/// (`dash_sdk_emergency_switch_flips_get`). `startAfterProTxHash` is null for the first page
/// or the 32-byte wire-order pro_tx_hash of the last flip of the previous page; `limit` 0 is
/// the SDK's default, and one outside `u16` throws. Null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_EmergencySwitchesNative_getFlips(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    switch_name: JString,
    start_after_pro_tx_hash: JByteArray,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(name) = read_cstring(env, &switch_name, "switchName") else {
            return ptr::null_mut();
        };
        let start_after = if start_after_pro_tx_hash.is_null() {
            None
        } else {
            let Some(bytes) = read_bytes32(env, &start_after_pro_tx_hash, "startAfterProTxHash")
            else {
                return ptr::null_mut();
            };
            Some(bytes)
        };
        let Some(limit) = to_unsigned::<u16>(env, limit.into(), "limit") else {
            return ptr::null_mut();
        };
        unsafe {
            let result = dash_sdk_emergency_switch_flips_get(
                sdk as *const SDKHandle,
                name.as_ptr(),
                start_after
                    .as_ref()
                    .map_or(ptr::null(), |bytes| bytes.as_ptr()),
                limit,
            );
            string_or_null(env, result)
        }
    })
}

/// Flip a switch for an evonode, or withdraw its flip, and wait for the response
/// (`dash_sdk_emergency_switch_vote_with_wait_result`).
///
/// * `voterProTxHash` / `votingPrivateKey` - each a 32-byte `byte[]`; the pro_tx_hash in wire
///   order, as for `DecisionProposalsNative.castVote`. The key is read through a zeroizing
///   buffer.
/// * `networkOrd` - `Network.ffiValue`, used for the signer's WIF encoding only.
///
/// Returns nothing on success; throws on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_EmergencySwitchesNative_vote(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    switch_name: JString,
    flipped: jboolean,
    voter_pro_tx_hash: JByteArray,
    voting_private_key: JByteArray,
    network_ord: jint,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(name) = read_cstring(env, &switch_name, "switchName") else {
            return ptr::null_mut();
        };
        let Some(pro_tx_hash) = read_bytes32(env, &voter_pro_tx_hash, "voterProTxHash") else {
            return ptr::null_mut();
        };
        let Some(voting_key) = read_key32_zeroizing(env, &voting_private_key, "votingPrivateKey")
        else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::new();
        let result = unsafe {
            dash_sdk_emergency_switch_vote_with_wait_result(
                sdk as *const SDKHandle,
                name.as_ptr(),
                flipped != 0,
                pro_tx_hash.as_ptr(),
                voting_key.as_ptr(),
                net_from_ord(network_ord),
                evidence.slot(want_wait_result),
            )
        };
        // take_error throws and frees on error.
        if unsafe { take_error(env, &result) } {
            return ptr::null_mut();
        }
        evidence.to_jstring(env)
    })
}

/// Flip a switch for an evonode, or withdraw its flip, with the host's signer and wait for
/// the response (`dash_sdk_emergency_switch_vote_with_signer_with_wait_result`): the vote of
/// `vote`, signed by `signerHandle` with the voting key Rust builds from `votingAddress`.
///
/// * `voterProTxHash` - a 32-byte `byte[]`, the pro_tx_hash in wire order, as for `vote`.
/// * `votingAddress` - a 20-byte `byte[]`, the hash160 of the compressed voting public key.
/// * `signerHandle` - a live `SignerHandle` the caller keeps alive for the call; rs-sdk-ffi
///   refuses 0.
///
/// Returns nothing on success; throws on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_EmergencySwitchesNative_voteWithSigner(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    switch_name: JString,
    flipped: jboolean,
    voter_pro_tx_hash: JByteArray,
    voting_address: JByteArray,
    signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(name) = read_cstring(env, &switch_name, "switchName") else {
            return ptr::null_mut();
        };
        let Some(pro_tx_hash) = read_bytes32(env, &voter_pro_tx_hash, "voterProTxHash") else {
            return ptr::null_mut();
        };
        let Some(address) = read_fixed_bytes::<20>(env, &voting_address, "votingAddress") else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::new();
        let result = unsafe {
            dash_sdk_emergency_switch_vote_with_signer_with_wait_result(
                sdk as *const SDKHandle,
                name.as_ptr(),
                flipped != 0,
                pro_tx_hash.as_ptr(),
                address.as_ptr(),
                signer_handle as *const SignerHandle,
                evidence.slot(want_wait_result),
            )
        };
        // take_error throws and frees on error.
        if unsafe { take_error(env, &result) } {
            return ptr::null_mut();
        }
        evidence.to_jstring(env)
    })
}

#[cfg(test)]
mod tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    const EMERGENCY_SWITCHES_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/EmergencySwitchesNative.kt"
    ));

    fn kotlin_signature(name: &str) -> (Vec<String>, String) {
        kotlin_signature_in(EMERGENCY_SWITCHES_NATIVE_KT, name)
    }

    fn types(types: &[&str]) -> Vec<String> {
        types.iter().map(|kind| kind.to_string()).collect()
    }

    /// JNI binds an export by its name alone: a Kotlin declaration whose parameters drifted
    /// from the export's would hand it the wrong JVM values at run time.
    #[test]
    fn should_declare_every_export_as_it_takes_its_arguments() {
        assert_eq!(
            kotlin_signature("getSwitches"),
            (types(&["Long"]), "String?".to_string())
        );
        assert_eq!(
            kotlin_signature("getFlips"),
            (
                types(&["Long", "String", "ByteArray?", "Int"]),
                "String?".to_string()
            )
        );
        assert_eq!(
            kotlin_signature("vote"),
            (
                types(&[
                    "Long",
                    "String",
                    "Boolean",
                    "ByteArray",
                    "ByteArray",
                    "Int",
                    "Boolean"
                ]),
                "String?".to_string()
            )
        );
        assert_eq!(
            kotlin_signature("voteWithSigner"),
            (
                types(&[
                    "Long",
                    "String",
                    "Boolean",
                    "ByteArray",
                    "ByteArray",
                    "Long",
                    "Boolean"
                ]),
                "String?".to_string()
            )
        );
    }
}
