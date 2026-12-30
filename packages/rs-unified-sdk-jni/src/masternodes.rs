//! JNI bridge for a wallet's own masternodes and their credit claim: the
//! masternode list (`platform_wallet_manager_list_masternodes_v2`), which
//! withdrawal keys the wallet holds
//! (`platform_wallet_manager_masternode_withdrawal_keys`), what a claim from
//! a balance may be (`platform_wallet_manager_identity_withdrawal_amounts`)
//! and the claim itself (`platform_wallet_manager_masternode_withdraw`).
//!
//! Every decision stays in `platform-wallet` (the aggregation of the
//! provider transactions, which keys the wallet holds, the owner-key and
//! destination rules, the signing). This module reads JVM values, narrows
//! them to the FFI widths with an error for a value out of range, calls the
//! FFI and copies the plain-data results into JSON.
//!
//! The record JSON ([`MasternodeJson`]) is shared with the tracked
//! masternode exports (`tracked_masternodes.rs`), whose records are the same
//! FFI entry.

#![allow(clippy::missing_safety_doc)]

use crate::dpns_marketplace::read_id32;
use crate::support::{
    guard, read_jcstring, take_pwffi_error, throw_handback_failure, throw_sdk_exception,
    JCStringError, HANDBACK_MESSAGE,
};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jboolean, jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::error::PlatformWalletFFIResultCode;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_withdrawal::{
    platform_wallet_manager_identity_withdrawal_amounts, IdentityWithdrawalAmountsFFI,
};
use platform_wallet_ffi::masternode_withdrawal::{
    platform_wallet_manager_masternode_withdraw_with_wait_result,
    platform_wallet_manager_masternode_withdrawal_keys, MasternodeWithdrawalKeysFFI,
};
use platform_wallet_ffi::{MasternodeEntryFFI, MasternodeEntryV2FFI};
use rs_sdk_ffi::MnemonicResolverHandle;
use serde::Serialize;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

/// One masternode as `MasternodesNative.list` hands it to Kotlin. Every
/// field of [`MasternodeEntryV2FFI`] is copied; a field the FFI gates with a
/// `has_*` flag is `null` when the flag is clear.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MasternodeJson {
    pro_tx_hash: String,
    has_registration: bool,
    registration_height: u32,
    order_index: u32,
    type_index: u32,
    is_evonode: bool,
    revoked: bool,
    revocation_reason: u16,
    status: u8,
    tx_count: u32,
    collateral_txid: Option<String>,
    collateral_vout: u32,
    owner_key_hash: Option<String>,
    voting_key_hash: Option<String>,
    service_address: Option<String>,
    platform_http_port: Option<u16>,
    owner_address: Option<String>,
    voting_address: Option<String>,
    operator_public_key: Option<String>,
    platform_node_id: Option<String>,
    payout_address: Option<String>,
    operator_pseudo_address: Option<String>,
    platform_node_address: Option<String>,
    operator_in_wallet: bool,
    operator_account_type: u8,
    operator_key_index: u32,
    platform_in_wallet: bool,
    platform_account_type: u8,
    platform_key_index: u32,
    platform_ownership_checked: bool,
    source: u8,
    label: Option<String>,
}

/// The withdrawal keys as `MasternodesNative.withdrawalKeys` hands them to
/// Kotlin: `ownerKeyIndex` is `null` unless the wallet holds the owner key.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct WithdrawalKeysJson {
    owner_key_index: Option<u32>,
    transfer_key_in_wallet: bool,
    payout_address: Option<String>,
}

/// What a withdrawal may be as `MasternodesNative.withdrawalAmounts` hands it
/// to Kotlin: `maximum` is `null` while none is possible.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct WithdrawalAmountsJson {
    minimum: u64,
    maximum: Option<u64>,
    fee_reserve: u64,
}

impl From<IdentityWithdrawalAmountsFFI> for WithdrawalAmountsJson {
    fn from(amounts: IdentityWithdrawalAmountsFFI) -> Self {
        Self {
            minimum: amounts.minimum,
            maximum: amounts.has_maximum.then_some(amounts.maximum),
            fee_reserve: amounts.fee_reserve,
        }
    }
}

/// A C string the FFI owns, copied; `None` for null.
unsafe fn owned_text(value: *const c_char) -> Option<String> {
    (!value.is_null()).then(|| CStr::from_ptr(value).to_string_lossy().into_owned())
}

fn gated_hex(present: bool, bytes: &[u8]) -> Option<String> {
    present.then(|| hex::encode(bytes))
}

pub(crate) unsafe fn masternode_json(entry: &MasternodeEntryV2FFI) -> MasternodeJson {
    let v1: &MasternodeEntryFFI = &entry.v1;
    MasternodeJson {
        pro_tx_hash: hex::encode(v1.pro_tx_hash),
        has_registration: v1.has_registration,
        registration_height: v1.registration_height,
        order_index: v1.order_index,
        type_index: v1.type_index,
        is_evonode: v1.is_evonode,
        revoked: v1.revoked,
        revocation_reason: v1.revocation_reason,
        status: v1.status,
        tx_count: v1.tx_count,
        collateral_txid: gated_hex(v1.has_collateral, &v1.collateral_txid),
        // Swift reads 0 when there is no collateral; the FFI leaves the
        // field as it is, so it is copied only under its flag.
        collateral_vout: if v1.has_collateral {
            v1.collateral_vout
        } else {
            0
        },
        owner_key_hash: gated_hex(v1.has_owner_key_hash, &v1.owner_key_hash),
        voting_key_hash: gated_hex(v1.has_voting_key_hash, &v1.voting_key_hash),
        service_address: owned_text(v1.service_address),
        platform_http_port: v1.has_platform_http_port.then_some(v1.platform_http_port),
        owner_address: owned_text(v1.owner_address),
        voting_address: owned_text(v1.voting_address),
        operator_public_key: gated_hex(v1.has_operator_key, &v1.operator_public_key),
        platform_node_id: gated_hex(v1.has_platform_node_id, &v1.platform_node_id),
        payout_address: owned_text(v1.payout_address),
        operator_pseudo_address: owned_text(v1.operator_pseudo_address),
        platform_node_address: owned_text(v1.platform_node_address),
        operator_in_wallet: v1.operator_in_wallet,
        operator_account_type: v1.operator_account_type,
        operator_key_index: v1.operator_key_index,
        platform_in_wallet: v1.platform_in_wallet,
        platform_account_type: v1.platform_account_type,
        platform_key_index: v1.platform_key_index,
        platform_ownership_checked: v1.platform_ownership_checked,
        source: entry.source,
        label: owned_text(entry.label),
    }
}

/// The records of an entry array the FFI handed over, copied, with the array
/// freed (`platform_wallet_manager_free_masternodes_v2`). Empty for a null
/// array or a count of 0, which the FFI hands over for no records.
///
/// # Safety
/// `entries` and `count` are what a successful FFI call wrote, not yet freed.
pub(crate) unsafe fn take_masternode_rows(
    entries: *const MasternodeEntryV2FFI,
    count: usize,
) -> Vec<MasternodeJson> {
    if entries.is_null() || count == 0 {
        return Vec::new();
    }
    // SAFETY: on success the FFI hands over `count` entries it owns until
    // the free below.
    let rows = std::slice::from_raw_parts(entries, count)
        .iter()
        .map(|entry| masternode_json(entry))
        .collect();
    platform_wallet_ffi::platform_wallet_manager_free_masternodes_v2(
        entries as *mut MasternodeEntryV2FFI,
        count,
    );
    rows
}

/// The JSON of `value` as a Java string; `null` with an exception thrown
/// when it can not be built.
pub(crate) fn json_jstring<T: Serialize>(env: &mut JNIEnv, value: &T) -> jstring {
    let text = match serde_json::to_string(value) {
        Ok(text) => text,
        Err(e) => {
            throw_sdk_exception(env, 99, &format!("could not encode the result: {e}"));
            return ptr::null_mut();
        }
    };
    env.new_string(text)
        .map(|string| string.into_raw())
        .unwrap_or(ptr::null_mut())
}

/// The owner-key index hint as the FFI takes it: `(false, 0)` when Kotlin
/// passes none, the `u32` when it fits, an exception when it does not.
fn read_owner_key_index_hint(
    env: &mut JNIEnv,
    has_hint: jboolean,
    hint: jlong,
) -> Option<(bool, u32)> {
    if has_hint == 0 {
        return Some((false, 0));
    }
    match u32::try_from(hint) {
        Ok(hint) => Some((true, hint)),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("ownerKeyIndexHint {hint} is not a 32-bit unsigned index"),
            );
            None
        }
    }
}

/// A destination address, `None` for a null string. A string with a NUL
/// would reach Rust cut short and is refused.
pub(crate) fn optional_cstring(
    env: &mut JNIEnv,
    value: &JString,
    field: &str,
) -> Result<Option<CString>, ()> {
    if value.is_null() {
        return Ok(None);
    }
    match read_jcstring(env, value) {
        Ok(text) => Ok(Some(text)),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} must not contain NUL"));
            Err(())
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            Err(())
        }
    }
}

/// `MasternodesNative.list(managerHandle, walletId): String`, over
/// `platform_wallet_manager_list_masternodes_v2`: a JSON array of
/// [`MasternodeJson`], in the order Rust returns them. A failed read throws;
/// it is never an empty list.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_MasternodesNative_list(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut entries: *const MasternodeEntryV2FFI = ptr::null();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_list_masternodes_v2(
                manager_handle as Handle,
                wallet_id.as_ptr(),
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

/// `MasternodesNative.withdrawalKeys(managerHandle, walletId, proTxHash,
/// hasOwnerKeyIndexHint, ownerKeyIndexHint): String`, over
/// `platform_wallet_manager_masternode_withdrawal_keys`: the JSON of
/// [`WithdrawalKeysJson`]. `proTxHash` is in wire order, as the list
/// returns it.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_MasternodesNative_withdrawalKeys(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    pro_tx_hash: JByteArray,
    has_owner_key_index_hint: jboolean,
    owner_key_index_hint: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return ptr::null_mut();
        };
        let Some((has_hint, hint)) =
            read_owner_key_index_hint(env, has_owner_key_index_hint, owner_key_index_hint)
        else {
            return ptr::null_mut();
        };
        let mut out = MasternodeWithdrawalKeysFFI {
            owner_key_in_wallet: false,
            owner_key_index: 0,
            transfer_key_in_wallet: false,
            payout_address: ptr::null_mut(),
        };
        let result = unsafe {
            platform_wallet_manager_masternode_withdrawal_keys(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                pro_tx_hash.as_ptr(),
                has_hint,
                hint,
                &mut out,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let payout_address = unsafe { owned_text(out.payout_address) };
        if !out.payout_address.is_null() {
            unsafe { platform_wallet_ffi::platform_wallet_string_free(out.payout_address) };
        }
        json_jstring(
            env,
            &WithdrawalKeysJson {
                owner_key_index: out.owner_key_in_wallet.then_some(out.owner_key_index),
                transfer_key_in_wallet: out.transfer_key_in_wallet,
                payout_address,
            },
        )
    })
}

/// `MasternodesNative.withdrawalAmounts(managerHandle, balanceCredits):
/// String`, over `platform_wallet_manager_identity_withdrawal_amounts`: the
/// JSON of [`WithdrawalAmountsJson`]. A negative balance is refused here.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_MasternodesNative_withdrawalAmounts(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    balance_credits: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(balance) = u64::try_from(balance_credits) else {
            throw_sdk_exception(env, 1, "balanceCredits must be non-negative");
            return ptr::null_mut();
        };
        let mut out = IdentityWithdrawalAmountsFFI::default();
        let result = unsafe {
            platform_wallet_manager_identity_withdrawal_amounts(
                manager_handle as Handle,
                balance,
                &mut out,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        json_jstring(env, &WithdrawalAmountsJson::from(out))
    })
}

/// `MasternodesNative.withdraw(managerHandle, walletId, proTxHash,
/// amountCredits, useOwnerKey, destinationAddress, hasOwnerKeyIndexHint,
/// ownerKeyIndexHint, resolverHandle): Long`, over
/// `platform_wallet_manager_masternode_withdraw`. Returns the identity's
/// remaining balance. A negative amount is refused here, before the FFI;
/// every other rule (the owner key pays the payout address only, the
/// destination's network) is Rust's.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_MasternodesNative_withdraw(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    pro_tx_hash: JByteArray,
    amount_credits: jlong,
    use_owner_key: jboolean,
    destination_address: JString,
    has_owner_key_index_hint: jboolean,
    owner_key_index_hint: jlong,
    resolver_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return 0;
        };
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return 0;
        };
        let Ok(amount) = u64::try_from(amount_credits) else {
            throw_sdk_exception(env, 1, "amountCredits must be non-negative");
            return 0;
        };
        let Ok(destination) = optional_cstring(env, &destination_address, "destinationAddress")
        else {
            return 0;
        };
        let Some((has_hint, hint)) =
            read_owner_key_index_hint(env, has_owner_key_index_hint, owner_key_index_hint)
        else {
            return 0;
        };
        if resolver_handle == 0 {
            throw_sdk_exception(env, 1, "resolverHandle must not be 0");
            return 0;
        }
        let mut remaining: u64 = 0;
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_masternode_withdraw_with_wait_result(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                pro_tx_hash.as_ptr(),
                amount,
                use_owner_key != 0,
                destination
                    .as_ref()
                    .map_or(ptr::null(), |text| text.as_ptr()),
                has_hint,
                hint,
                resolver_handle as *mut MnemonicResolverHandle,
                &mut remaining,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        // The claim went through: a balance Kotlin can not hold is a
        // handback failure, never a refusal.
        evidence.deliver(env, &wait_result_out);
        match jlong::try_from(remaining) {
            Ok(remaining) => remaining,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision_proposals::tests::kotlin_signature_in;

    const MASTERNODES_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/MasternodesNative.kt"
    ));

    fn empty_entry() -> MasternodeEntryV2FFI {
        MasternodeEntryV2FFI {
            v1: MasternodeEntryFFI {
                pro_tx_hash: [0xAA; 32],
                has_registration: true,
                registration_height: 7,
                order_index: 1,
                type_index: 2,
                is_evonode: false,
                revoked: false,
                revocation_reason: 0,
                status: 0,
                tx_count: 3,
                collateral_txid: [0xBB; 32],
                collateral_vout: 9,
                has_collateral: false,
                owner_key_hash: [0xCC; 20],
                has_owner_key_hash: true,
                voting_key_hash: [0xDD; 20],
                has_voting_key_hash: false,
                service_address: ptr::null_mut(),
                platform_http_port: 443,
                has_platform_http_port: false,
                owner_address: ptr::null_mut(),
                voting_address: ptr::null_mut(),
                operator_public_key: [0xEE; 48],
                has_operator_key: false,
                platform_node_id: [0x11; 20],
                has_platform_node_id: false,
                payout_address: ptr::null_mut(),
                operator_pseudo_address: ptr::null_mut(),
                platform_node_address: ptr::null_mut(),
                operator_in_wallet: false,
                operator_account_type: 10,
                operator_key_index: 4,
                platform_in_wallet: false,
                platform_account_type: 11,
                platform_key_index: 5,
                platform_ownership_checked: true,
            },
            source: 1,
            label: ptr::null_mut(),
        }
    }

    #[test]
    fn should_copy_a_gated_field_only_under_its_flag() {
        let json = unsafe { masternode_json(&empty_entry()) };
        assert_eq!(json.pro_tx_hash, "aa".repeat(32));
        assert_eq!(json.collateral_txid, None);
        assert_eq!(json.collateral_vout, 0, "no collateral reads as vout 0");
        assert_eq!(json.owner_key_hash, Some("cc".repeat(20)));
        assert_eq!(json.voting_key_hash, None);
        assert_eq!(json.platform_http_port, None);
        assert_eq!(json.operator_public_key, None);
        assert_eq!(json.platform_node_id, None);
        assert_eq!(json.source, 1);
        assert_eq!(json.label, None);
    }

    #[test]
    fn should_copy_the_strings_the_ffi_owns() {
        let service = CString::new("1.2.3.4:9999").expect("no NUL");
        let label = CString::new("my node").expect("no NUL");
        let mut entry = empty_entry();
        entry.v1.service_address = service.as_ptr() as *mut c_char;
        entry.v1.has_platform_http_port = true;
        entry.label = label.as_ptr() as *mut c_char;
        let json = unsafe { masternode_json(&entry) };
        assert_eq!(json.service_address.as_deref(), Some("1.2.3.4:9999"));
        assert_eq!(json.platform_http_port, Some(443));
        assert_eq!(json.label.as_deref(), Some("my node"));
    }

    #[test]
    fn should_hand_over_the_largest_withdrawal_only_when_there_is_one() {
        let json = |has_maximum| {
            serde_json::to_string(&WithdrawalAmountsJson::from(IdentityWithdrawalAmountsFFI {
                minimum: 1,
                maximum: 2,
                has_maximum,
                fee_reserve: 3,
            }))
            .expect("serializable")
        };
        assert_eq!(json(true), r#"{"minimum":1,"maximum":2,"feeReserve":3}"#);
        assert_eq!(
            json(false),
            r#"{"minimum":1,"maximum":null,"feeReserve":3}"#
        );
    }

    /// JNI binds an export by its name alone, so a drifted declaration fails only at run time.
    #[test]
    fn should_declare_the_withdrawal_amounts_as_the_export_takes_them() {
        assert_eq!(
            kotlin_signature_in(MASTERNODES_NATIVE_KT, "withdrawalAmounts"),
            (
                vec!["Long".to_string(), "Long".to_string()],
                "String".to_string()
            )
        );
    }

    #[test]
    fn should_name_the_fields_kotlin_reads() {
        let text = serde_json::to_string(&unsafe { masternode_json(&empty_entry()) })
            .expect("serializable");
        for field in [
            "\"proTxHash\"",
            "\"platformHttpPort\"",
            "\"operatorPseudoAddress\"",
            "\"platformOwnershipChecked\"",
            "\"source\"",
            "\"label\"",
        ] {
            assert!(text.contains(field), "{field} missing from {text}");
        }
        let keys = serde_json::to_string(&WithdrawalKeysJson {
            owner_key_index: None,
            transfer_key_in_wallet: true,
            payout_address: Some("yP".to_string()),
        })
        .expect("serializable");
        assert_eq!(
            keys,
            "{\"ownerKeyIndex\":null,\"transferKeyInWallet\":true,\"payoutAddress\":\"yP\"}"
        );
    }
}
