//! JNI bridge for the identity-token sync calls beyond start, stop, running,
//! sync now and register (those are in `wallet_manager.rs`): whether a pass
//! is in flight, the interval, an identity's last sync, unregistering, the
//! watched tokens, and the cached rows.
//!
//! Each export calls the `platform_wallet_manager_identity_sync_*` entry
//! point the Swift SDK's `PlatformWalletManagerIdentitySync.swift` calls and
//! copies its plain-data result out. The sync rules (the interval clamp, what
//! a row holds, what an unregistered identity does) are the wallet's.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.IdentityTokenSyncNative`,
//! driven by `wallet/PlatformWalletManagerIdentityTokenSync.kt`.

#![allow(clippy::missing_safety_doc)]

use crate::dpns_marketplace::read_id32;
use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
use jni::objects::{JByteArray, JClass};
use jni::sys::{jboolean, jbyteArray, jlong, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    platform_wallet_manager_identity_sync_is_syncing,
    platform_wallet_manager_identity_sync_last_sync_unix_seconds,
    platform_wallet_manager_identity_sync_set_interval,
    platform_wallet_manager_identity_sync_state_all,
    platform_wallet_manager_identity_sync_state_for_identity,
    platform_wallet_manager_identity_sync_state_free,
    platform_wallet_manager_identity_sync_unregister_identity,
    platform_wallet_manager_identity_sync_update_watched_tokens, IdentityTokenSyncInfoFFI,
};
use std::ptr;

/// Bytes of one encoded row: identity, token and contract ids, then the
/// balance and the identity contract nonce as big-endian `u64`s.
const ROW_LEN: usize = 32 * 3 + 8 + 8;

/// Append `rows` to `out`, each [`ROW_LEN`] bytes.
fn encode_rows(rows: &[IdentityTokenSyncInfoFFI], out: &mut Vec<u8>) {
    for row in rows {
        out.extend_from_slice(&row.identity_id);
        out.extend_from_slice(&row.token_id);
        out.extend_from_slice(&row.contract_id);
        out.extend_from_slice(&row.balance.to_be_bytes());
        out.extend_from_slice(&row.identity_contract_nonce.to_be_bytes());
    }
}

/// `u32 count` (big-endian) then the rows.
fn encode_row_list(rows: &[IdentityTokenSyncInfoFFI]) -> Result<Vec<u8>, String> {
    let count =
        u32::try_from(rows.len()).map_err(|_| format!("{} sync rows do not fit", rows.len()))?;
    let mut out = Vec::with_capacity(4 + rows.len() * ROW_LEN);
    out.extend_from_slice(&count.to_be_bytes());
    encode_rows(rows, &mut out);
    Ok(out)
}

/// Copy a Rust-owned row array into a slice-owned `Vec` and free it.
///
/// # Safety
/// `rows` must be null or an array of `count` rows from one of the
/// `identity_sync_state_*` getters, not freed yet.
unsafe fn take_rows(
    rows: *mut IdentityTokenSyncInfoFFI,
    count: usize,
) -> Vec<IdentityTokenSyncInfoFFI> {
    if rows.is_null() || count == 0 {
        return Vec::new();
    }
    let copied = std::slice::from_raw_parts(rows, count).to_vec();
    platform_wallet_manager_identity_sync_state_free(rows, count);
    copied
}

fn new_byte_array(env: &mut JNIEnv, bytes: &[u8]) -> jbyteArray {
    env.byte_array_from_slice(bytes)
        .map(|a| a.into_raw())
        .unwrap_or(ptr::null_mut())
}

/// Read the flat `32 * N` token id buffer the register call also takes.
fn read_token_ids(env: &mut JNIEnv, arr: &JByteArray) -> Option<Vec<u8>> {
    let tokens = match env.convert_byte_array(arr) {
        Ok(bytes) => bytes,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "tokenIds byte[] was null/invalid");
            return None;
        }
    };
    if tokens.len() % 32 != 0 {
        throw_sdk_exception(
            env,
            1,
            &format!(
                "tokenIds must be a multiple of 32 bytes, got {}",
                tokens.len()
            ),
        );
        return None;
    }
    Some(tokens)
}

/// `IdentityTokenSyncNative.isSyncing(managerHandle): Boolean`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityTokenSyncNative_isSyncing(
    mut env: JNIEnv,
    _class: JClass,
    manager: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let mut syncing = false;
        let result = unsafe {
            platform_wallet_manager_identity_sync_is_syncing(manager as Handle, &mut syncing)
        };
        if take_pwffi_error(env, result) || !syncing {
            JNI_FALSE
        } else {
            JNI_TRUE
        }
    })
}

/// `IdentityTokenSyncNative.setInterval(managerHandle, seconds)`: `seconds`
/// is the raw bits of a `u64`; Rust clamps it.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityTokenSyncNative_setInterval(
    mut env: JNIEnv,
    _class: JClass,
    manager: jlong,
    seconds: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_manager_identity_sync_set_interval(manager as Handle, seconds as u64)
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `IdentityTokenSyncNative.lastSyncUnixSeconds(managerHandle, identityId):
/// Long`, the raw bits of the `u64` Rust wrote (0 for never).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityTokenSyncNative_lastSyncUnixSeconds(
    mut env: JNIEnv,
    _class: JClass,
    manager: jlong,
    identity_id: JByteArray,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        let mut last_sync: u64 = 0;
        let result = unsafe {
            platform_wallet_manager_identity_sync_last_sync_unix_seconds(
                manager as Handle,
                identity.as_ptr(),
                &mut last_sync,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        last_sync as jlong
    })
}

/// `IdentityTokenSyncNative.unregisterIdentity(managerHandle, identityId)`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityTokenSyncNative_unregisterIdentity(
    mut env: JNIEnv,
    _class: JClass,
    manager: jlong,
    identity_id: JByteArray,
) {
    guard(&mut env, (), |env| {
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return;
        };
        let result = unsafe {
            platform_wallet_manager_identity_sync_unregister_identity(
                manager as Handle,
                identity.as_ptr(),
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `IdentityTokenSyncNative.updateWatchedTokens(managerHandle, identityId,
/// tokenIds)`: `tokenIds` is the token ids back to back (`32 * N` bytes).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityTokenSyncNative_updateWatchedTokens(
    mut env: JNIEnv,
    _class: JClass,
    manager: jlong,
    identity_id: JByteArray,
    token_ids: JByteArray,
) {
    guard(&mut env, (), |env| {
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return;
        };
        let Some(tokens) = read_token_ids(env, &token_ids) else {
            return;
        };
        let result = unsafe {
            platform_wallet_manager_identity_sync_update_watched_tokens(
                manager as Handle,
                identity.as_ptr(),
                tokens.as_ptr(),
                tokens.len() / 32,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// `IdentityTokenSyncNative.stateForIdentity(managerHandle, identityId):
/// ByteArray?`. `null` when Rust has no state for the identity; otherwise
/// `u64 lastSyncUnixSeconds` (big-endian), then the row list
/// ([`encode_row_list`]).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityTokenSyncNative_stateForIdentity(
    mut env: JNIEnv,
    _class: JClass,
    manager: jlong,
    identity_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let mut rows: *mut IdentityTokenSyncInfoFFI = ptr::null_mut();
        let mut count: usize = 0;
        let mut last_sync: u64 = 0;
        let result = unsafe {
            platform_wallet_manager_identity_sync_state_for_identity(
                manager as Handle,
                identity.as_ptr(),
                &mut rows,
                &mut count,
                &mut last_sync,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        // Rust signals "no state" with a null array, as the Swift SDK reads it.
        let no_state = rows.is_null();
        let rows = unsafe { take_rows(rows, count) };
        if no_state {
            return ptr::null_mut();
        }
        let list = match encode_row_list(&rows) {
            Ok(list) => list,
            Err(message) => {
                throw_sdk_exception(env, 1, &message);
                return ptr::null_mut();
            }
        };
        let mut out = Vec::with_capacity(8 + list.len());
        out.extend_from_slice(&last_sync.to_be_bytes());
        out.extend_from_slice(&list);
        new_byte_array(env, &out)
    })
}

/// `IdentityTokenSyncNative.allRows(managerHandle): ByteArray`: the row list
/// ([`encode_row_list`]) of every cached identity.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityTokenSyncNative_allRows(
    mut env: JNIEnv,
    _class: JClass,
    manager: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut rows: *mut IdentityTokenSyncInfoFFI = ptr::null_mut();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_manager_identity_sync_state_all(
                manager as Handle,
                &mut rows,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let rows = unsafe { take_rows(rows, count) };
        match encode_row_list(&rows) {
            Ok(list) => new_byte_array(env, &list),
            Err(message) => {
                throw_sdk_exception(env, 1, &message);
                ptr::null_mut()
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(seed: u8, balance: u64, nonce: u64) -> IdentityTokenSyncInfoFFI {
        IdentityTokenSyncInfoFFI {
            identity_id: [seed; 32],
            token_id: [seed.wrapping_add(1); 32],
            contract_id: [seed.wrapping_add(2); 32],
            balance,
            identity_contract_nonce: nonce,
        }
    }

    #[test]
    fn should_encode_a_count_then_fixed_width_rows() {
        let encoded = encode_row_list(&[row(1, 5, 7), row(9, u64::MAX, 0)]).expect("fits");
        assert_eq!(encoded.len(), 4 + 2 * ROW_LEN);
        assert_eq!(&encoded[..4], &2u32.to_be_bytes());
        let first = &encoded[4..4 + ROW_LEN];
        assert_eq!(&first[..32], &[1u8; 32]);
        assert_eq!(&first[32..64], &[2u8; 32]);
        assert_eq!(&first[64..96], &[3u8; 32]);
        assert_eq!(&first[96..104], &5u64.to_be_bytes());
        assert_eq!(&first[104..112], &7u64.to_be_bytes());
        let second = &encoded[4 + ROW_LEN..];
        assert_eq!(&second[96..104], &u64::MAX.to_be_bytes());
    }

    #[test]
    fn should_encode_no_rows_as_a_zero_count() {
        assert_eq!(
            encode_row_list(&[]).expect("fits"),
            0u32.to_be_bytes().to_vec()
        );
    }
}
