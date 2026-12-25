//! JNI exports for the data contract reads the Swift SDK has beside the single
//! fetch: a keep-history contract's history and several contracts at once.
//! Each export marshals ONE C function of `rs-sdk-ffi`
//! (`dash_sdk_data_contract_fetch_history`, `dash_sdk_data_contracts_fetch_many`):
//! it reads the JVM arguments, calls the C function and copies the JSON it
//! returns into a JVM string.
//!
//! rs-sdk decides everything: the proofs, which entries a history page holds
//! and which contracts Platform proves absent. A JVM value the C type cannot
//! hold (a null id, a negative limit or offset) throws code 1
//! (`InvalidParameter`) before any C call.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.ContractQueriesNative`.

use crate::contract_moderation::read_cstring_array;
use crate::decision_proposals::{read_cstring, string_or_null, to_unsigned};
use crate::support::{guard, throw_sdk_exception};
use jni::objects::{JClass, JObjectArray, JString};
use jni::sys::{jlong, jstring};
use jni::JNIEnv;
use rs_sdk_ffi::{
    dash_sdk_data_contract_fetch_history, dash_sdk_data_contracts_fetch_many, SDKHandle,
};
use std::ffi::CString;
use std::ptr;

/// The contract ids as the JSON array of base58 strings the many-fetch takes.
fn ids_json(ids: &[CString]) -> Result<CString, String> {
    let ids = ids
        .iter()
        .map(|id| {
            id.to_str()
                .map_err(|e| format!("contractIds holds an id that is not UTF-8: {e}"))
        })
        .collect::<Result<Vec<&str>, String>>()?;
    let json = serde_json::to_string(&ids).map_err(|e| format!("contractIds: {e}"))?;
    CString::new(json).map_err(|e| format!("contractIds: {e}"))
}

/// The history of the keep-history contract `contractId` (base58), as the
/// JSON object
/// `{"entries":[{"time_ms","version","contract":{"id","owner_id"}}]}`
/// (`dash_sdk_data_contract_fetch_history`); null after throwing.
///
/// `limit` and `offset` must fit a `u32` and are passed as they are, 0
/// included (which the C function reads as Platform's default count and no
/// offset);
/// `startAtMs` is an unsigned 64-bit time crossing as its two's-complement
/// `long`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractQueriesNative_dataContractFetchHistory(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    limit: jlong,
    offset: jlong,
    start_at_ms: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(limit) = to_unsigned::<u32>(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let Some(offset) = to_unsigned::<u32>(env, offset, "offset") else {
            return ptr::null_mut();
        };
        unsafe {
            let result = dash_sdk_data_contract_fetch_history(
                sdk as *const SDKHandle,
                id.as_ptr(),
                limit,
                offset,
                start_at_ms as u64,
            );
            string_or_null(env, result)
        }
    })
}

/// The contracts `contractIds` (base58), fetched in one proved request, as
/// the JSON object mapping each id to its contract JSON, or to null when
/// Platform proves it absent (`dash_sdk_data_contracts_fetch_many`); null
/// after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractQueriesNative_dataContractsFetchMany(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_ids: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(ids) = read_cstring_array(env, &contract_ids, "contractIds") else {
            return ptr::null_mut();
        };
        let ids = match ids_json(&ids) {
            Ok(ids) => ids,
            Err(message) => {
                throw_sdk_exception(env, 1, &message);
                return ptr::null_mut();
            }
        };
        unsafe {
            let result = dash_sdk_data_contracts_fetch_many(sdk as *const SDKHandle, ids.as_ptr());
            string_or_null(env, result)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision_proposals::tests::kotlin_signature_in;

    const CONTRACT_QUERIES_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ContractQueriesNative.kt"
    ));

    fn cstrings(values: &[&str]) -> Vec<CString> {
        values
            .iter()
            .map(|value| CString::new(*value).expect("test ids hold no NUL"))
            .collect()
    }

    #[test]
    fn should_pass_the_ids_as_a_json_array_in_the_order_given() {
        let json = ids_json(&cstrings(&["B", "A"])).expect("the ids encode");
        assert_eq!(json.to_str().expect("the JSON is UTF-8"), r#"["B","A"]"#);
    }

    #[test]
    fn should_pass_no_ids_as_an_empty_array() {
        let json = ids_json(&[]).expect("no ids encode");
        assert_eq!(json.to_str().expect("the JSON is UTF-8"), "[]");
    }

    #[test]
    fn should_escape_an_id_that_would_break_the_array() {
        let json = ids_json(&cstrings(&[r#"a","b"#])).expect("the id encodes");
        assert_eq!(json.to_str().expect("the JSON is UTF-8"), r#"["a\",\"b"]"#);
    }

    /// JNI binds an export by its name alone: a Kotlin declaration whose
    /// parameters drifted from the export's would hand it the wrong JVM
    /// values at run time, which only an instrumented test would catch.
    #[test]
    fn should_declare_the_reads_as_the_exports_take_them() {
        assert_eq!(
            kotlin_signature_in(CONTRACT_QUERIES_NATIVE_KT, "dataContractFetchHistory"),
            (
                ["Long", "String", "Long", "Long", "Long"]
                    .map(String::from)
                    .to_vec(),
                "String?".to_string()
            )
        );
        assert_eq!(
            kotlin_signature_in(CONTRACT_QUERIES_NATIVE_KT, "dataContractsFetchMany"),
            (
                ["Long", "Array<String>"].map(String::from).to_vec(),
                "String?".to_string()
            )
        );
    }
}
