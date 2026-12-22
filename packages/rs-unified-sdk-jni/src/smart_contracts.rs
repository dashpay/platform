//! JNI exports for contracts with code (protocol version 17). The reads and the evonode vote
//! marshal the `dash_sdk_smart_contract_*` functions of `rs-sdk-ffi`, the call and the action
//! the `platform_wallet_smart_contract_*` functions of `rs-platform-wallet-ffi`: each reads the
//! JVM arguments, calls the C function, copies the result into a JVM value and frees every Rust
//! allocation the result carried before returning.
//!
//! An error throws `DashSDKException`. An argument the JVM value cannot carry into the C type
//! throws code 1 (`InvalidParameter`) before any C call; everything the C functions and Rust
//! behind them check is left to them.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.SmartContractsNative`.

use crate::contract_moderation_wallet::{paid_output, read_signer};
use crate::decision_proposals::{
    read_bytes32, read_cstring, read_fixed_bytes, read_key32_zeroizing, string_or_null,
};
use crate::results::take_error;
use crate::support::{guard, net_from_ord};
use crate::wait_result::WaitResultOut;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    platform_wallet_smart_contract_act, platform_wallet_smart_contract_call,
    PlatformWalletFFIResult,
};
use rs_sdk_ffi::{
    dash_sdk_smart_contract_query, dash_sdk_smart_contract_token_holder_id,
    dash_sdk_smart_contract_vote_with_signer_with_wait_result,
    dash_sdk_smart_contract_vote_with_wait_result, SDKHandle, SignerHandle,
};
use std::os::raw::c_char;
use std::ptr;

/// The answer to a question about contracts with code, as JSON
/// (`dash_sdk_smart_contract_query`). Null when what was asked for does not exist, and after
/// throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SmartContractsNative_query(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    query_json: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(query) = read_cstring(env, &query_json, "queryJson") else {
            return ptr::null_mut();
        };
        unsafe {
            let result = dash_sdk_smart_contract_query(sdk as *const SDKHandle, query.as_ptr());
            string_or_null(env, result)
        }
    })
}

/// The id the tokens of a contract's bucket are held under, base58
/// (`dash_sdk_smart_contract_token_holder_id`). Null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SmartContractsNative_tokenHolderId(
    mut env: JNIEnv,
    _class: JClass,
    contract_id: JString,
    bucket: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract_id) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(bucket) = read_cstring(env, &bucket, "bucket") else {
            return ptr::null_mut();
        };
        unsafe {
            let result =
                dash_sdk_smart_contract_token_holder_id(contract_id.as_ptr(), bucket.as_ptr());
            string_or_null(env, result)
        }
    })
}

/// Vote for an evonode in a poll about a contract, or withdraw its vote, and wait for the
/// response (`dash_sdk_smart_contract_vote_with_wait_result`). Returns the evidence of the wait
/// if `wantWaitResult`, or null; throws on error.
///
/// * `voterProTxHash` / `votingPrivateKey` - each a 32-byte `byte[]`; the pro_tx_hash in wire
///   order. The key is read through a zeroizing buffer.
/// * `networkOrd` - `Network.ffiValue`, used for the signer's WIF encoding only.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SmartContractsNative_vote(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    subject_json: JString,
    in_favour: jboolean,
    voter_pro_tx_hash: JByteArray,
    voting_private_key: JByteArray,
    network_ord: jint,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract_id) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(subject) = read_cstring(env, &subject_json, "subjectJson") else {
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
            dash_sdk_smart_contract_vote_with_wait_result(
                sdk as *const SDKHandle,
                contract_id.as_ptr(),
                subject.as_ptr(),
                in_favour != 0,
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

/// The vote of `vote`, signed by `signerHandle` with the voting key Rust builds from
/// `votingAddress` (`dash_sdk_smart_contract_vote_with_signer_with_wait_result`).
///
/// * `votingAddress` - a 20-byte `byte[]`, the hash160 of the compressed voting public key.
/// * `signerHandle` - a live `SignerHandle` the caller keeps alive for the call; rs-sdk-ffi
///   refuses 0.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SmartContractsNative_voteWithSigner(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    subject_json: JString,
    in_favour: jboolean,
    voter_pro_tx_hash: JByteArray,
    voting_address: JByteArray,
    signer_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract_id) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(subject) = read_cstring(env, &subject_json, "subjectJson") else {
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
            dash_sdk_smart_contract_vote_with_signer_with_wait_result(
                sdk as *const SDKHandle,
                contract_id.as_ptr(),
                subject.as_ptr(),
                in_favour != 0,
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

/// Call a method of a contract, signed by an identity of the wallet
/// (`platform_wallet_smart_contract_call`): `{"returned", "receiptId", "receipt"}`. Null after
/// throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SmartContractsNative_call(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    contract_id: JByteArray,
    call_json: JString,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        write(
            env,
            platform_wallet_smart_contract_call,
            "platform_wallet_smart_contract_call",
            wallet_handle,
            &identity_id,
            &contract_id,
            &call_json,
            signer_handle,
        )
    })
}

/// Do anything else an identity of the wallet can do with a contract
/// (`platform_wallet_smart_contract_act`): what the action left, tagged by its `$type`. Null
/// after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SmartContractsNative_act(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    contract_id: JByteArray,
    action_json: JString,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        write(
            env,
            platform_wallet_smart_contract_act,
            "platform_wallet_smart_contract_act",
            wallet_handle,
            &identity_id,
            &contract_id,
            &action_json,
            signer_handle,
        )
    })
}

type WalletWrite = unsafe extern "C" fn(
    Handle,
    *const u8,
    *const u8,
    *const c_char,
    *mut SignerHandle,
    *mut *mut c_char,
) -> PlatformWalletFFIResult;

#[allow(clippy::too_many_arguments)]
fn write(
    env: &mut JNIEnv,
    export: WalletWrite,
    name: &str,
    wallet_handle: jlong,
    identity_id: &JByteArray,
    contract_id: &JByteArray,
    json: &JString,
    signer_handle: jlong,
) -> jstring {
    let Some(identity) = read_fixed_bytes::<32>(env, identity_id, "identityId") else {
        return ptr::null_mut();
    };
    let Some(contract) = read_fixed_bytes::<32>(env, contract_id, "contractId") else {
        return ptr::null_mut();
    };
    let Some(json) = read_cstring(env, json, "json") else {
        return ptr::null_mut();
    };
    let Some(signer) = read_signer(env, signer_handle) else {
        return ptr::null_mut();
    };
    let mut out_json: *mut c_char = ptr::null_mut();
    unsafe {
        let result = export(
            wallet_handle as Handle,
            identity.as_ptr(),
            contract.as_ptr(),
            json.as_ptr(),
            signer,
            &mut out_json,
        );
        paid_output(env, result, out_json, name)
    }
}

#[cfg(test)]
mod tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    const SMART_CONTRACTS_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/SmartContractsNative.kt"
    ));

    /// JNI binds an export by its name alone: a Kotlin declaration whose parameters drifted
    /// from the export's would hand it the wrong JVM values at run time.
    #[test]
    fn should_declare_every_export_as_it_takes_its_arguments() {
        let vote = [
            "Long",
            "String",
            "String",
            "Boolean",
            "ByteArray",
            "ByteArray",
        ];
        let write = ["Long", "ByteArray", "ByteArray", "String", "Long"];
        for (name, parameters, returns) in [
            ("query", vec!["Long", "String"], "String?"),
            ("tokenHolderId", vec!["String", "String"], "String?"),
            ("vote", [&vote[..], &["Int", "Boolean"]].concat(), "String?"),
            (
                "voteWithSigner",
                [&vote[..], &["Long", "Boolean"]].concat(),
                "String?",
            ),
            ("call", write.to_vec(), "String?"),
            ("act", write.to_vec(), "String?"),
        ] {
            let parameters: Vec<String> = parameters.into_iter().map(String::from).collect();
            assert_eq!(
                kotlin_signature_in(SMART_CONTRACTS_NATIVE_KT, name),
                (parameters, returns.to_string()),
                "{name}"
            );
        }
    }
}
