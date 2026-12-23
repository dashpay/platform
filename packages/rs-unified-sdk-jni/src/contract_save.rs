//! JNI export for storing a fetched data contract: marshals
//! `platform_wallet_plan_contract_save` of `platform-wallet-ffi`, which decides what the save
//! does to the stored row. Rust decides; Kotlin reads the row, writes what the plan says.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.ContractSaveNative`.

use crate::decision_proposals::{
    read_cstring, read_fixed_bytes, take_unpaid_wallet_json, to_unsigned,
};
use crate::support::{guard, take_pwffi_error};
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jlong, jstring, JNI_FALSE};
use jni::JNIEnv;
use platform_wallet_ffi::platform_wallet_plan_contract_save;
use std::os::raw::c_char;
use std::ptr;

/// How to store the contract `contractJson`, fetched for the 32-byte `contractId`
/// (`platform_wallet_plan_contract_save`), as the plan JSON object; null after throwing.
/// `storedVersion` and `storedOnThisNetwork` describe the stored row when `hasStored`; both
/// versions are unsigned 32-bit numbers in a `Long`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractSaveNative_planContractSave(
    mut env: JNIEnv,
    _class: JClass,
    contract_json: JString,
    contract_id: JByteArray,
    has_stored: jboolean,
    stored_version: jlong,
    stored_on_this_network: jboolean,
    minimum_version: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract_json) = read_cstring(env, &contract_json, "contractJson") else {
            return ptr::null_mut();
        };
        let Some(contract_id) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(stored_version) = to_unsigned::<u32>(env, stored_version, "storedVersion") else {
            return ptr::null_mut();
        };
        let Some(minimum_version) = to_unsigned::<u32>(env, minimum_version, "minimumVersion")
        else {
            return ptr::null_mut();
        };
        let mut out_plan_json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_plan_contract_save(
                contract_json.as_ptr(),
                contract_id.as_ptr(),
                has_stored != JNI_FALSE,
                stored_version,
                stored_on_this_network != JNI_FALSE,
                minimum_version,
                &mut out_plan_json,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let Some(json) = (unsafe {
            take_unpaid_wallet_json(env, out_plan_json, "platform_wallet_plan_contract_save")
        }) else {
            return ptr::null_mut();
        };
        env.new_string(json)
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

#[cfg(test)]
mod tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    const CONTRACT_SAVE_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ContractSaveNative.kt"
    ));

    /// JNI binds an export by its name alone, so a Kotlin declaration that drifted from it
    /// would hand it the wrong JVM values at run time.
    #[test]
    fn should_declare_the_plan_as_the_export_takes_it() {
        assert_eq!(
            kotlin_signature_in(CONTRACT_SAVE_NATIVE_KT, "planContractSave"),
            (
                ["String", "ByteArray", "Boolean", "Long", "Boolean", "Long"]
                    .map(String::from)
                    .to_vec(),
                "String".to_string()
            )
        );
    }
}
