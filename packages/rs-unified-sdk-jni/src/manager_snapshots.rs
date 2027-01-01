//! JNI bridge for the wallet manager's in-memory diagnostic snapshots, the
//! accessors the Swift SDK reads in `PlatformWalletManagerDiagnostics.swift`
//! (dashpay/platform#7236). Each export marshals one `platform_wallet_ffi`
//! `manager_diagnostics` call and frees what it returned; the snapshot logic
//! lives in `platform_wallet::manager::accessors`.
//!
//! * `listWalletIds` -> `platform_wallet_manager_list_wallet_ids`
//! * `platformAddressSyncConfig` -> `platform_wallet_manager_platform_address_sync_config`
//! * `identitySyncConfig` -> `platform_wallet_manager_identity_sync_config`
//! * `coreWalletState` -> `platform_wallet_core_wallet_state`
//! * `identityWalletState` -> `platform_wallet_identity_wallet_state`
//! * `platformAddressProviderState` -> `platform_wallet_platform_address_provider_state`
//! * `instantSendLockTxids` -> `platform_wallet_instant_send_locks`
//! * `identityManagerOutOfWalletIds` -> `platform_wallet_identity_manager_out_of_wallet_ids`
//! * `identityManagerWalletIdentities` -> `platform_wallet_identity_manager_wallet_identities`
//!
//! The tracked asset lock snapshot already crosses through
//! `WalletManagerNative.trackedAssetLocks`.
//!
//! Numbers cross as `long[]` (a `u64` keeps its bits; Kotlin reads it
//! unsigned), id lists as one flat `byte[]` of 32-byte ids. A per-wallet state
//! Rust reports `NotFound` for (no such wallet on the manager) returns null
//! without an exception; every other failure throws.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.ManagerSnapshotsNative`.

use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
use jni::objects::{JByteArray, JClass};
use jni::sys::{jbyteArray, jlong, jlongArray};
use jni::JNIEnv;
use platform_wallet_ffi::core_wallet_types::{
    CoreWalletStateFFI, IdentitySyncConfigFFI, IdentityWalletStateFFI,
    PlatformAddressProviderStateFFI, PlatformAddressSyncConfigFFI, WalletIdentityRowFFI,
};
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::manager_diagnostics::{
    platform_wallet_core_wallet_state, platform_wallet_identity_manager_out_of_wallet_ids,
    platform_wallet_identity_manager_out_of_wallet_ids_free,
    platform_wallet_identity_manager_wallet_identities,
    platform_wallet_identity_manager_wallet_identities_free, platform_wallet_identity_wallet_state,
    platform_wallet_instant_send_locks, platform_wallet_instant_send_locks_free,
    platform_wallet_manager_free_wallet_ids, platform_wallet_manager_identity_sync_config,
    platform_wallet_manager_list_wallet_ids, platform_wallet_manager_platform_address_sync_config,
    platform_wallet_platform_address_provider_state,
};
use std::ptr;

/// Bytes of one `identityManagerWalletIdentities` row: the registration index
/// as 4 little-endian bytes, then the 32-byte identity id.
const WALLET_IDENTITY_ROW_LEN: usize = 36;

/// The 32-byte wallet id of `wallet_id`; throws and returns `None` otherwise.
pub(crate) fn read_wallet_id(env: &mut JNIEnv, wallet_id: &JByteArray) -> Option<[u8; 32]> {
    let bytes = match env.convert_byte_array(wallet_id) {
        Ok(bytes) => bytes,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "walletId byte[] was null/invalid");
            return None;
        }
    };
    let Ok(id) = <[u8; 32]>::try_from(bytes.as_slice()) else {
        throw_sdk_exception(
            env,
            1,
            &format!("walletId must be 32 bytes, got {}", bytes.len()),
        );
        return None;
    };
    Some(id)
}

/// `(missing, failed)` of `result`: `missing` when it is Rust's `NotFound`
/// (freed here, no exception), `failed` after throwing any other failure
/// (as `take_pwffi_error`), both `false` on success.
fn not_found_or_failed(env: &mut JNIEnv, mut result: PlatformWalletFFIResult) -> (bool, bool) {
    if result.code == PlatformWalletFFIResultCode::NotFound {
        // SAFETY: `result` is a fresh result owned here; its message is freed once.
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        return (true, false);
    }
    (false, take_pwffi_error(env, result))
}

/// A `long[]` of `values`, or null after a failed allocation.
fn long_array(env: &mut JNIEnv, values: &[jlong]) -> jlongArray {
    let Ok(array) = env.new_long_array(values.len() as i32) else {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 99, "snapshot array allocation failed");
        return ptr::null_mut();
    };
    if env.set_long_array_region(&array, 0, values).is_err() {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 99, "snapshot array write failed");
        return ptr::null_mut();
    }
    array.into_raw()
}

/// A `byte[]` copy of `count * width` bytes at `bytes`, or an empty array.
fn flat_bytes(env: &mut JNIEnv, bytes: *const u8, count: usize, width: usize) -> jbyteArray {
    let slice: &[u8] = if bytes.is_null() || count == 0 {
        &[]
    } else {
        // SAFETY: Rust handed back `count` rows of `width` bytes at `bytes`,
        // live until the caller frees them after this copy.
        unsafe { std::slice::from_raw_parts(bytes, count * width) }
    };
    match env.byte_array_from_slice(slice) {
        Ok(array) => array.into_raw(),
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 99, "snapshot byte array allocation failed");
            ptr::null_mut()
        }
    }
}

/// Every wallet id registered on the manager, as concatenated 32-byte ids.
/// Null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_listWalletIds(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut bytes: *const u8 = ptr::null();
        let mut count = 0usize;
        let result = unsafe {
            platform_wallet_manager_list_wallet_ids(
                manager_handle as Handle,
                &mut bytes,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe { platform_wallet_manager_free_wallet_ids(bytes as *mut u8, count) };
            return ptr::null_mut();
        }
        let array = flat_bytes(env, bytes, count, 32);
        unsafe { platform_wallet_manager_free_wallet_ids(bytes as *mut u8, count) };
        array
    })
}

/// The Platform address sync configuration as
/// `[intervalSeconds, watchListSize, lastEventUnixSeconds]`. Null after
/// throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_platformAddressSyncConfig(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut out = PlatformAddressSyncConfigFFI {
            interval_seconds: 0,
            watch_list_size: 0,
            last_event_unix_seconds: 0,
        };
        let result = unsafe {
            platform_wallet_manager_platform_address_sync_config(manager_handle as Handle, &mut out)
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        long_array(
            env,
            &[
                out.interval_seconds as jlong,
                out.watch_list_size as jlong,
                out.last_event_unix_seconds as jlong,
            ],
        )
    })
}

/// The identity sync configuration as `[intervalSeconds, queueDepth]`. Null
/// after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_identitySyncConfig(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut out = IdentitySyncConfigFFI {
            interval_seconds: 0,
            queue_depth: 0,
        };
        let result = unsafe {
            platform_wallet_manager_identity_sync_config(manager_handle as Handle, &mut out)
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        long_array(
            env,
            &[out.interval_seconds as jlong, out.queue_depth as jlong],
        )
    })
}

/// The Core state of the wallet as `[syncedHeight, lastProcessedHeight]`; null
/// without an exception when the manager has no such wallet, null after
/// throwing otherwise.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_coreWalletState(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_wallet_id(env, &wallet_id) else {
            return ptr::null_mut();
        };
        let mut out = CoreWalletStateFFI {
            synced_height: 0,
            last_processed_height: 0,
        };
        let result = unsafe {
            platform_wallet_core_wallet_state(manager_handle as Handle, id.as_ptr(), &mut out)
        };
        let (missing, failed) = not_found_or_failed(env, result);
        if missing || failed {
            return ptr::null_mut();
        }
        long_array(
            env,
            &[
                jlong::from(out.synced_height),
                jlong::from(out.last_processed_height),
            ],
        )
    })
}

/// The identity state of the wallet as `[lastScannedIndex, scanPending]`
/// (`scanPending` 1 or 0); null without an exception when the manager has no
/// such wallet, null after throwing otherwise.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_identityWalletState(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_wallet_id(env, &wallet_id) else {
            return ptr::null_mut();
        };
        let mut out = IdentityWalletStateFFI {
            last_scanned_index: 0,
            scan_pending: false,
        };
        let result = unsafe {
            platform_wallet_identity_wallet_state(manager_handle as Handle, id.as_ptr(), &mut out)
        };
        let (missing, failed) = not_found_or_failed(env, result);
        if missing || failed {
            return ptr::null_mut();
        }
        long_array(
            env,
            &[
                jlong::from(out.last_scanned_index),
                jlong::from(out.scan_pending),
            ],
        )
    })
}

/// The Platform address provider state of the wallet as
/// `[initialized, accountsWatched, foundCount, knownBalancesCount,
/// watermarkHeight]` (`initialized` 1 or 0); null without an exception when
/// the manager has no such wallet, null after throwing otherwise.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_platformAddressProviderState(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_wallet_id(env, &wallet_id) else {
            return ptr::null_mut();
        };
        let mut out = PlatformAddressProviderStateFFI {
            initialized: false,
            accounts_watched: 0,
            found_count: 0,
            known_balances_count: 0,
            watermark_height: 0,
        };
        let result = unsafe {
            platform_wallet_platform_address_provider_state(
                manager_handle as Handle,
                id.as_ptr(),
                &mut out,
            )
        };
        let (missing, failed) = not_found_or_failed(env, result);
        if missing || failed {
            return ptr::null_mut();
        }
        long_array(
            env,
            &[
                jlong::from(out.initialized),
                out.accounts_watched as jlong,
                out.found_count as jlong,
                out.known_balances_count as jlong,
                jlong::from(out.watermark_height),
            ],
        )
    })
}

/// The txids of the wallet's InstantSend locks, as concatenated 32-byte txids.
/// Null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_instantSendLockTxids(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_wallet_id(env, &wallet_id) else {
            return ptr::null_mut();
        };
        let mut bytes: *const u8 = ptr::null();
        let mut count = 0usize;
        let result = unsafe {
            platform_wallet_instant_send_locks(
                manager_handle as Handle,
                id.as_ptr(),
                &mut bytes,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe { platform_wallet_instant_send_locks_free(bytes as *mut u8, count) };
            return ptr::null_mut();
        }
        let array = flat_bytes(env, bytes, count, 32);
        unsafe { platform_wallet_instant_send_locks_free(bytes as *mut u8, count) };
        array
    })
}

/// The ids of the identities the wallet's identity manager tracks outside the
/// wallet, as concatenated 32-byte ids. Null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_identityManagerOutOfWalletIds(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_wallet_id(env, &wallet_id) else {
            return ptr::null_mut();
        };
        let mut bytes: *const u8 = ptr::null();
        let mut count = 0usize;
        let result = unsafe {
            platform_wallet_identity_manager_out_of_wallet_ids(
                manager_handle as Handle,
                id.as_ptr(),
                &mut bytes,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe {
                platform_wallet_identity_manager_out_of_wallet_ids_free(bytes as *mut u8, count)
            };
            return ptr::null_mut();
        }
        let array = flat_bytes(env, bytes, count, 32);
        unsafe { platform_wallet_identity_manager_out_of_wallet_ids_free(bytes as *mut u8, count) };
        array
    })
}

/// The wallet's own identities by registration index, as concatenated
/// 36-byte rows (the index as 4 little-endian bytes, then the 32-byte identity
/// id). Null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ManagerSnapshotsNative_identityManagerWalletIdentities(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_wallet_id(env, &wallet_id) else {
            return ptr::null_mut();
        };
        let mut rows: *const WalletIdentityRowFFI = ptr::null();
        let mut count = 0usize;
        let result = unsafe {
            platform_wallet_identity_manager_wallet_identities(
                manager_handle as Handle,
                id.as_ptr(),
                &mut rows,
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe {
                platform_wallet_identity_manager_wallet_identities_free(rows as *mut _, count)
            };
            return ptr::null_mut();
        }
        let native: &[WalletIdentityRowFFI] = if rows.is_null() || count == 0 {
            &[]
        } else {
            // SAFETY: Rust handed back `count` rows at `rows`, live until freed below.
            unsafe { std::slice::from_raw_parts(rows, count) }
        };
        let flat = wallet_identity_rows(native);
        unsafe { platform_wallet_identity_manager_wallet_identities_free(rows as *mut _, count) };
        match env.byte_array_from_slice(&flat) {
            Ok(array) => array.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "snapshot byte array allocation failed");
                ptr::null_mut()
            }
        }
    })
}

/// The rows in the flat layout `identityManagerWalletIdentities` returns.
fn wallet_identity_rows(rows: &[WalletIdentityRowFFI]) -> Vec<u8> {
    let mut flat = Vec::with_capacity(rows.len() * WALLET_IDENTITY_ROW_LEN);
    for row in rows {
        flat.extend_from_slice(&row.registration_index.to_le_bytes());
        flat.extend_from_slice(&row.identity_id);
    }
    flat
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision_proposals::tests::kotlin_signature_in;

    const MANAGER_SNAPSHOTS_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ManagerSnapshotsNative.kt"
    ));

    #[test]
    fn should_put_the_index_little_endian_before_the_id_in_wallet_identity_rows() {
        let rows = [
            WalletIdentityRowFFI {
                registration_index: 1,
                identity_id: [0xaa; 32],
            },
            WalletIdentityRowFFI {
                registration_index: 0x0102_0304,
                identity_id: [0x55; 32],
            },
        ];
        let flat = wallet_identity_rows(&rows);
        assert_eq!(flat.len(), 2 * WALLET_IDENTITY_ROW_LEN);
        assert_eq!(&flat[0..4], &[1, 0, 0, 0]);
        assert_eq!(&flat[4..36], &[0xaa; 32]);
        assert_eq!(&flat[36..40], &[4, 3, 2, 1]);
        assert_eq!(&flat[40..72], &[0x55; 32]);
    }

    #[test]
    fn should_write_an_empty_buffer_for_no_rows() {
        assert!(wallet_identity_rows(&[]).is_empty());
    }

    /// Each export takes the manager handle (and a wallet id for a per-wallet
    /// state) and returns what its Kotlin declaration names.
    #[test]
    fn should_declare_the_exports_as_they_take_their_arguments() {
        let kotlin = |name| kotlin_signature_in(MANAGER_SNAPSHOTS_NATIVE_KT, name);
        let manager_only = |returns: &str| (vec!["Long".to_string()], returns.to_string());
        let per_wallet = |returns: &str| {
            (
                vec!["Long".to_string(), "ByteArray".to_string()],
                returns.to_string(),
            )
        };
        assert_eq!(kotlin("listWalletIds"), manager_only("ByteArray"));
        assert_eq!(
            kotlin("platformAddressSyncConfig"),
            manager_only("LongArray")
        );
        assert_eq!(kotlin("identitySyncConfig"), manager_only("LongArray"));
        assert_eq!(kotlin("coreWalletState"), per_wallet("LongArray?"));
        assert_eq!(kotlin("identityWalletState"), per_wallet("LongArray?"));
        assert_eq!(
            kotlin("platformAddressProviderState"),
            per_wallet("LongArray?")
        );
        assert_eq!(kotlin("instantSendLockTxids"), per_wallet("ByteArray"));
        assert_eq!(
            kotlin("identityManagerOutOfWalletIds"),
            per_wallet("ByteArray")
        );
        assert_eq!(
            kotlin("identityManagerWalletIdentities"),
            per_wallet("ByteArray")
        );
    }
}
