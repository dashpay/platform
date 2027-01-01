//! JNI bridge for the masternodes a person follows without owning them
//! ("tracked" masternodes) and for finding a masternode to follow. Each
//! export marshals ONE C function of `platform-wallet-ffi`:
//!
//! * `track` -> `platform_wallet_manager_track_masternode`,
//! * `untrack` -> `platform_wallet_manager_untrack_masternode`,
//! * `setLabel` -> `platform_wallet_manager_set_tracked_masternode_label`,
//! * `list` -> `platform_wallet_manager_list_tracked_masternodes`,
//! * `refresh` -> `platform_wallet_manager_refresh_tracked_masternode`,
//! * `capabilities` -> `platform_wallet_masternode_capabilities`,
//! * `withdraw` -> `platform_wallet_manager_tracked_masternode_withdraw`,
//! * `locate` -> `platform_wallet_manager_locate_masternode`,
//! * `verifyKey` -> `platform_wallet_manager_masternode_verify_key`.
//!
//! Every decision stays in `platform-wallet` (what a locator text names,
//! which roles a key fills, what a set of roles allows, the owner-key and
//! destination rules of a withdrawal, the signing). This module reads JVM
//! values, narrows them to the FFI widths with an error for a value out of
//! range, calls the FFI and copies the plain-data results into JSON. A
//! record is the same JSON `MasternodesNative.list` returns
//! ([`crate::masternodes::MasternodeJson`], `source == 1`).
//!
//! The private key a withdrawal signs with or a check reads, and the locator
//! text, which may be a private key, cross JNI as UTF-8 bytes (a `java.lang.String` cannot
//! be scrubbed) into a buffer zeroed on drop, which lives for the one C call.
//! The JVM array is the Kotlin caller's to zero. Neither text is logged or
//! put in an exception message: a refusal carries the C function's reason,
//! which never contains the text. The C function makes its own copy of the
//! text for the call; that copy is `platform-wallet-ffi`'s.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.TrackedMasternodesNative`.

#![allow(clippy::missing_safety_doc)]

use crate::dpns_marketplace::read_id32;
use crate::masternode_voting_key::read_text_zeroizing;
use crate::masternodes::{json_jstring, optional_cstring, take_masternode_rows, MasternodeJson};
use crate::support::{
    guard, take_pwffi_error, throw_handback_failure, throw_sdk_exception, HANDBACK_MESSAGE,
};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::error::PlatformWalletFFIResultCode;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::masternode_locator::{
    platform_wallet_manager_free_masternode_matches, platform_wallet_manager_locate_masternode,
    platform_wallet_manager_masternode_verify_key, MasternodeLocateMatchFFI,
};
use platform_wallet_ffi::tracked_masternode::{
    platform_wallet_manager_list_tracked_masternodes,
    platform_wallet_manager_refresh_tracked_masternode,
    platform_wallet_manager_set_tracked_masternode_label, platform_wallet_manager_track_masternode,
    platform_wallet_manager_tracked_masternode_withdraw_with_wait_result,
    platform_wallet_manager_untrack_masternode, platform_wallet_masternode_capabilities,
};
use platform_wallet_ffi::MasternodeEntryV2FFI;
use serde::Serialize;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

/// One masternode a locator text names, as `TrackedMasternodesNative.locate`
/// hands it to Kotlin. Every field of [`MasternodeLocateMatchFFI`] is copied;
/// a field the FFI gates with a flag is `null` when the flag is clear.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct LocateMatchJson {
    pro_tx_hash: String,
    service_address: Option<String>,
    platform_http_port: Option<u16>,
    operator_public_key: String,
    voting_key_id: String,
    platform_node_id: Option<String>,
    is_valid: bool,
    is_evonode: bool,
    matched_by: u8,
    matched_key_roles: u8,
    in_wallet_id: Option<String>,
    already_tracked: bool,
}

/// What `TrackedMasternodesNative.locate` returns: the matches in the FFI's
/// order, the outcome of the Platform step and, when that step failed, why.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct LocateResultJson {
    matches: Vec<LocateMatchJson>,
    platform_lookup: u8,
    platform_error: Option<String>,
}

unsafe fn locate_match_json(entry: &MasternodeLocateMatchFFI) -> LocateMatchJson {
    LocateMatchJson {
        pro_tx_hash: hex::encode(entry.pro_tx_hash),
        service_address: (!entry.service_address.is_null()).then(|| {
            CStr::from_ptr(entry.service_address)
                .to_string_lossy()
                .into_owned()
        }),
        platform_http_port: entry
            .has_platform_http_port
            .then_some(entry.platform_http_port),
        operator_public_key: hex::encode(entry.operator_public_key),
        voting_key_id: hex::encode(entry.voting_key_id),
        platform_node_id: entry
            .has_platform_node_id
            .then(|| hex::encode(entry.platform_node_id)),
        is_valid: entry.is_valid,
        is_evonode: entry.is_evonode,
        matched_by: entry.matched_by,
        matched_key_roles: entry.matched_key_roles,
        in_wallet_id: entry.in_wallet.then(|| hex::encode(entry.wallet_id)),
        already_tracked: entry.already_tracked,
    }
}

/// The one record a successful track or refresh hands over, as a Java
/// string of its JSON, with the FFI's array freed. `null` with an exception
/// thrown when the FFI handed over none (Swift throws `notFound` there).
unsafe fn one_record_jstring(
    env: &mut JNIEnv,
    entries: *const MasternodeEntryV2FFI,
    count: usize,
) -> jstring {
    let mut rows: Vec<MasternodeJson> = take_masternode_rows(entries, count);
    if rows.is_empty() {
        throw_sdk_exception(env, 99, "the call succeeded but returned no record");
        return ptr::null_mut();
    }
    json_jstring(env, &rows.swap_remove(0))
}

/// `TrackedMasternodesNative.track(managerHandle, proTxHash, label): String`,
/// over `platform_wallet_manager_track_masternode`: the JSON of the new
/// record. `proTxHash` is in wire order; a null `label` is no label.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_track(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    pro_tx_hash: JByteArray,
    label: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return ptr::null_mut();
        };
        let Ok(label) = optional_cstring(env, &label, "label") else {
            return ptr::null_mut();
        };
        let mut entries: *const MasternodeEntryV2FFI = ptr::null();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_manager_track_masternode(
                manager_handle as Handle,
                pro_tx_hash.as_ptr(),
                label.as_ref().map_or(ptr::null(), |text| text.as_ptr()),
                &mut entries,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        // SAFETY: the call succeeded, so the pair is the FFI's to free.
        unsafe { one_record_jstring(env, entries, count) }
    })
}

/// `TrackedMasternodesNative.untrack(managerHandle, proTxHash): Boolean`,
/// over `platform_wallet_manager_untrack_masternode`: whether a record
/// existed.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_untrack(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    pro_tx_hash: JByteArray,
) -> jboolean {
    guard(&mut env, 0, |env| {
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return 0;
        };
        let mut removed = false;
        let result = unsafe {
            platform_wallet_manager_untrack_masternode(
                manager_handle as Handle,
                pro_tx_hash.as_ptr(),
                &mut removed,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        jboolean::from(removed)
    })
}

/// `TrackedMasternodesNative.setLabel(managerHandle, proTxHash, label)`,
/// over `platform_wallet_manager_set_tracked_masternode_label`. A null
/// `label` clears it.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_setLabel(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    pro_tx_hash: JByteArray,
    label: JString,
) {
    guard(&mut env, (), |env| {
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return;
        };
        let Ok(label) = optional_cstring(env, &label, "label") else {
            return;
        };
        let result = unsafe {
            platform_wallet_manager_set_tracked_masternode_label(
                manager_handle as Handle,
                pro_tx_hash.as_ptr(),
                label.as_ref().map_or(ptr::null(), |text| text.as_ptr()),
            )
        };
        take_pwffi_error(env, result);
    })
}

/// `TrackedMasternodesNative.list(managerHandle): String`, over
/// `platform_wallet_manager_list_tracked_masternodes`: a JSON array of the
/// records, in the order Rust returns them. A failed read throws; it is
/// never an empty list.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_list(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut entries: *const MasternodeEntryV2FFI = ptr::null();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_manager_list_tracked_masternodes(
                manager_handle as Handle,
                &mut entries,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        // SAFETY: the call succeeded, so the pair is the FFI's to free.
        let rows = unsafe { take_masternode_rows(entries, count) };
        json_jstring(env, &rows)
    })
}

/// `TrackedMasternodesNative.refresh(managerHandle, proTxHash): String`,
/// over `platform_wallet_manager_refresh_tracked_masternode`: the JSON of
/// the refreshed record. Blocks for the network round trips.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_refresh(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    pro_tx_hash: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return ptr::null_mut();
        };
        let mut entries: *const MasternodeEntryV2FFI = ptr::null();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_manager_refresh_tracked_masternode(
                manager_handle as Handle,
                pro_tx_hash.as_ptr(),
                &mut entries,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        // SAFETY: the call succeeded, so the pair is the FFI's to free.
        unsafe { one_record_jstring(env, entries, count) }
    })
}

/// A JVM `int` as the `u8` the FFI takes for a role or a mask of roles; an
/// exception for a value that does not fit. Which values mean something is
/// Rust's to say.
fn read_u8(env: &mut JNIEnv, value: jint, field: &str) -> Option<u8> {
    match u8::try_from(value) {
        Ok(value) => Some(value),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("{field} {value} is not an 8-bit unsigned value"),
            );
            None
        }
    }
}

/// `TrackedMasternodesNative.capabilities(rolesMask): Int`, over
/// `platform_wallet_masternode_capabilities`: the capability bits (0
/// withdraw, 1 vote, 2 update service, 3 identifies the platform node) of
/// the key roles in `rolesMask` (bit = role discriminant). Rust decides them.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_capabilities(
    mut env: JNIEnv,
    _class: JClass,
    roles_mask: jint,
) -> jint {
    guard(&mut env, 0, |env| {
        let Some(roles_mask) = read_u8(env, roles_mask, "rolesMask") else {
            return 0;
        };
        let mut bits: u8 = 0;
        let result = unsafe { platform_wallet_masternode_capabilities(roles_mask, &mut bits) };
        if take_pwffi_error(env, result) {
            return 0;
        }
        jint::from(bits)
    })
}

/// `TrackedMasternodesNative.withdraw(managerHandle, proTxHash,
/// amountCredits, role, keyUtf8, destinationAddress): Long`, over
/// `platform_wallet_manager_tracked_masternode_withdraw`. Returns the
/// identity's new balance. A negative amount and a role outside a byte are
/// refused here, before the FFI; every other rule (which roles withdraw, the
/// owner key pays the payout address only, the key's form and network, the
/// destination's network) is Rust's.
///
/// `keyUtf8` is the private key text as UTF-8 bytes; see the module doc for
/// how it is held.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_withdraw(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    pro_tx_hash: JByteArray,
    amount_credits: jlong,
    role: jint,
    key_utf8: JByteArray,
    destination_address: JString,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return 0;
        };
        let Ok(amount) = u64::try_from(amount_credits) else {
            throw_sdk_exception(env, 1, "amountCredits must be non-negative");
            return 0;
        };
        let Some(role) = read_u8(env, role, "role") else {
            return 0;
        };
        let Ok(destination) = optional_cstring(env, &destination_address, "destinationAddress")
        else {
            return 0;
        };
        // Read last, so no refusal above leaves a copy of the key behind.
        let Some(key) = read_text_zeroizing(env, &key_utf8, "keyUtf8", "the private key") else {
            return 0;
        };
        let mut new_balance: u64 = 0;
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_tracked_masternode_withdraw_with_wait_result(
                manager_handle as Handle,
                pro_tx_hash.as_ptr(),
                amount,
                role,
                key.as_ptr().cast::<c_char>(),
                destination
                    .as_ref()
                    .map_or(ptr::null(), |text| text.as_ptr()),
                &mut new_balance,
                evidence.slot(wanted),
            )
        };
        drop(key);
        if take_pwffi_error(env, result) {
            return 0;
        }
        // The withdrawal went through: a balance Kotlin can not hold is a
        // handback failure, never a refusal.
        evidence.deliver(env, &wait_result_out);
        match jlong::try_from(new_balance) {
            Ok(new_balance) => new_balance,
            Err(_) => {
                throw_handback_failure(
                    env,
                    PlatformWalletFFIResultCode::ErrorSerialization,
                    HANDBACK_MESSAGE,
                );
                0
            }
        }
    })
}

/// `TrackedMasternodesNative.locate(managerHandle, textUtf8,
/// searchPlatform): String`, over `platform_wallet_manager_locate_masternode`:
/// the JSON of [`LocateResultJson`]. Blocks for a Platform round trip when
/// `searchPlatform` is set and the text is a secp256k1 key.
///
/// `textUtf8` is the locator text as UTF-8 bytes; it may be a private key,
/// so it is held like one (see the module doc).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_locate(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    text_utf8: JByteArray,
    search_platform: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(text) = read_text_zeroizing(env, &text_utf8, "textUtf8", "the text") else {
            return ptr::null_mut();
        };
        let mut matches: *const MasternodeLocateMatchFFI = ptr::null();
        let mut count: usize = 0;
        let mut platform_lookup: u8 = 0;
        let mut platform_error: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_manager_locate_masternode(
                manager_handle as Handle,
                text.as_ptr().cast::<c_char>(),
                search_platform != 0,
                &mut matches,
                &mut count,
                &mut platform_lookup,
                &mut platform_error,
            )
        };
        drop(text);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let rows: Vec<LocateMatchJson> = if matches.is_null() || count == 0 {
            Vec::new()
        } else {
            // SAFETY: on success the FFI hands over `count` matches it owns
            // until the free below.
            let rows = unsafe { std::slice::from_raw_parts(matches, count) }
                .iter()
                .map(|entry| unsafe { locate_match_json(entry) })
                .collect();
            unsafe {
                platform_wallet_manager_free_masternode_matches(
                    matches as *mut MasternodeLocateMatchFFI,
                    count,
                )
            };
            rows
        };
        let platform_error = if platform_error.is_null() {
            None
        } else {
            // SAFETY: a non-null reason is a C string the FFI owns until the
            // free below.
            let reason = unsafe { CStr::from_ptr(platform_error) }
                .to_string_lossy()
                .into_owned();
            unsafe { platform_wallet_ffi::platform_wallet_string_free(platform_error) };
            Some(reason)
        };
        json_jstring(
            env,
            &LocateResultJson {
                matches: rows,
                platform_lookup,
                platform_error,
            },
        )
    })
}

/// What `verifyKey` returns while an exception is pending: the FFI's
/// "unverifiable", which is never a pass.
const KEY_UNVERIFIABLE: jint = 2;

/// `TrackedMasternodesNative.verifyKey(managerHandle, proTxHash, role,
/// keyUtf8): Int`, over `platform_wallet_manager_masternode_verify_key`: the
/// FFI's verdict (0 matches, 1 does not match, 2 unverifiable) of the key
/// against the `role` key of the masternode `proTxHash` (wire order). Local;
/// no network. A role outside a byte is refused here, before the FFI; which
/// roles exist, which text is a key of a role and what the key is checked
/// against are Rust's.
///
/// `keyUtf8` is the private key text as UTF-8 bytes; see the module doc for
/// how it is held.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TrackedMasternodesNative_verifyKey(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    pro_tx_hash: JByteArray,
    role: jint,
    key_utf8: JByteArray,
) -> jint {
    guard(&mut env, KEY_UNVERIFIABLE, |env| {
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return KEY_UNVERIFIABLE;
        };
        let Some(role) = read_u8(env, role, "role") else {
            return KEY_UNVERIFIABLE;
        };
        // Read last, so no refusal above leaves a copy of the key behind.
        let Some(key) = read_text_zeroizing(env, &key_utf8, "keyUtf8", "the private key") else {
            return KEY_UNVERIFIABLE;
        };
        let mut verification: u8 = 2;
        let result = unsafe {
            platform_wallet_manager_masternode_verify_key(
                manager_handle as Handle,
                pro_tx_hash.as_ptr(),
                role,
                key.as_ptr().cast::<c_char>(),
                &mut verification,
            )
        };
        drop(key);
        if take_pwffi_error(env, result) {
            return KEY_UNVERIFIABLE;
        }
        jint::from(verification)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision_proposals::tests::kotlin_signature_in;
    use std::ffi::CString;

    const TRACKED_MASTERNODES_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/TrackedMasternodesNative.kt"
    ));

    fn types(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(|kind| kind.to_string()).collect()
    }

    fn entry() -> MasternodeLocateMatchFFI {
        MasternodeLocateMatchFFI {
            pro_tx_hash: [0xAA; 32],
            service_address: ptr::null_mut(),
            platform_http_port: 443,
            has_platform_http_port: false,
            operator_public_key: [0xBB; 48],
            voting_key_id: [0xCC; 20],
            platform_node_id: [0xDD; 20],
            has_platform_node_id: false,
            is_valid: true,
            is_evonode: false,
            matched_by: 0,
            matched_key_roles: 0,
            in_wallet: false,
            wallet_id: [0xEE; 32],
            already_tracked: false,
        }
    }

    /// JNI binds an export by its name alone: a Kotlin declaration whose
    /// parameters drifted from the export's would hand it the wrong JVM
    /// values at run time.
    #[test]
    fn should_declare_each_export_as_it_takes_its_arguments() {
        let kotlin = |name| kotlin_signature_in(TRACKED_MASTERNODES_NATIVE_KT, name);
        assert_eq!(
            kotlin("track"),
            (
                types(&["Long", "ByteArray", "String?"]),
                "String".to_string()
            )
        );
        assert_eq!(
            kotlin("untrack"),
            (types(&["Long", "ByteArray"]), "Boolean".to_string())
        );
        assert_eq!(
            kotlin("setLabel"),
            (types(&["Long", "ByteArray", "String?"]), "Unit".to_string())
        );
        assert_eq!(kotlin("list"), (types(&["Long"]), "String".to_string()));
        assert_eq!(
            kotlin("refresh"),
            (types(&["Long", "ByteArray"]), "String".to_string())
        );
        assert_eq!(kotlin("capabilities"), (types(&["Int"]), "Int".to_string()));
        assert_eq!(
            kotlin("withdraw"),
            (
                types(&[
                    "Long",
                    "ByteArray",
                    "Long",
                    "Int",
                    "ByteArray",
                    "String?",
                    "Array<String?>?"
                ]),
                "Long".to_string()
            )
        );
        assert_eq!(
            kotlin("locate"),
            (
                types(&["Long", "ByteArray", "Boolean"]),
                "String".to_string()
            )
        );
        assert_eq!(
            kotlin("verifyKey"),
            (
                types(&["Long", "ByteArray", "Int", "ByteArray"]),
                "Int".to_string()
            )
        );
    }

    /// The value handed back while an exception is pending is the FFI's own
    /// "unverifiable", the one the C function starts from.
    #[test]
    fn should_start_a_key_check_from_the_ffi_s_unverifiable() {
        let hash = [0u8; 32];
        let key = CString::new("x").expect("no NUL");
        let mut verification = 0u8;
        // An unknown role is refused before the handle is looked up.
        let mut result = unsafe {
            platform_wallet_manager_masternode_verify_key(
                0,
                hash.as_ptr(),
                42,
                key.as_ptr(),
                &mut verification,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(jint::from(verification), KEY_UNVERIFIABLE);
        unsafe { platform_wallet_ffi::platform_wallet_ffi_result_free(&mut result) };
    }

    #[test]
    fn should_copy_a_gated_match_field_only_under_its_flag() {
        let json = unsafe { locate_match_json(&entry()) };
        assert_eq!(json.pro_tx_hash, "aa".repeat(32));
        assert_eq!(json.service_address, None);
        assert_eq!(json.platform_http_port, None);
        assert_eq!(json.operator_public_key, "bb".repeat(48));
        assert_eq!(json.voting_key_id, "cc".repeat(20));
        assert_eq!(json.platform_node_id, None);
        assert_eq!(json.in_wallet_id, None);
        assert!(json.is_valid);
        assert!(!json.already_tracked);
    }

    #[test]
    fn should_copy_what_the_flags_gate_and_the_string_the_ffi_owns() {
        let service = CString::new("1.2.3.4:9999").expect("no NUL");
        let mut entry = entry();
        entry.service_address = service.as_ptr() as *mut c_char;
        entry.has_platform_http_port = true;
        entry.has_platform_node_id = true;
        entry.is_evonode = true;
        entry.matched_by = 2;
        entry.matched_key_roles = 0b1_0001;
        entry.in_wallet = true;
        entry.already_tracked = true;
        let json = unsafe { locate_match_json(&entry) };
        assert_eq!(json.service_address.as_deref(), Some("1.2.3.4:9999"));
        assert_eq!(json.platform_http_port, Some(443));
        assert_eq!(json.platform_node_id, Some("dd".repeat(20)));
        assert!(json.is_evonode);
        assert_eq!(json.matched_by, 2);
        assert_eq!(json.matched_key_roles, 0b1_0001);
        assert_eq!(json.in_wallet_id, Some("ee".repeat(32)));
        assert!(json.already_tracked);
    }

    #[test]
    fn should_name_the_fields_kotlin_reads() {
        let text = serde_json::to_string(&LocateResultJson {
            matches: vec![unsafe { locate_match_json(&entry()) }],
            platform_lookup: 3,
            platform_error: Some("no node answered".to_string()),
        })
        .expect("serializable");
        for field in [
            "\"matches\"",
            "\"proTxHash\"",
            "\"serviceAddress\"",
            "\"platformHttpPort\"",
            "\"operatorPublicKey\"",
            "\"votingKeyId\"",
            "\"platformNodeId\"",
            "\"isValid\"",
            "\"isEvonode\"",
            "\"matchedBy\"",
            "\"matchedKeyRoles\"",
            "\"inWalletId\"",
            "\"alreadyTracked\"",
            "\"platformLookup\":3",
            "\"platformError\":\"no node answered\"",
        ] {
            assert!(text.contains(field), "{field} missing from {text}");
        }
        let empty = serde_json::to_string(&LocateResultJson {
            matches: Vec::new(),
            platform_lookup: 0,
            platform_error: None,
        })
        .expect("serializable");
        assert_eq!(
            empty,
            "{\"matches\":[],\"platformLookup\":0,\"platformError\":null}"
        );
    }

    /// The capability bits are Rust's: this export only carries them.
    #[test]
    fn should_carry_the_capability_bits_rust_decides() {
        let mut bits = 0xFFu8;
        let mut result = unsafe { platform_wallet_masternode_capabilities(0, &mut bits) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(bits, 0);
        unsafe { platform_wallet_ffi::platform_wallet_ffi_result_free(&mut result) };
        // The owner key (role 0) and the payout address key (role 4) each
        // withdraw; neither votes.
        for mask in [1u8, 1 << 4] {
            let mut result = unsafe { platform_wallet_masternode_capabilities(mask, &mut bits) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(bits, 1, "roles mask {mask:#b}");
            unsafe { platform_wallet_ffi::platform_wallet_ffi_result_free(&mut result) };
        }
    }

    /// No record and no array is what the FFI hands over for nothing found.
    #[test]
    fn should_read_a_null_entry_array_as_no_records() {
        assert!(unsafe { take_masternode_rows(ptr::null(), 0) }.is_empty());
        assert!(unsafe { take_masternode_rows(ptr::null(), 3) }.is_empty());
    }
}
