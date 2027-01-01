//! JNI exports for the identity asset locks a wallet has not finished: the
//! list, its refresh from Platform, and the user's agreement to pay beside one.
//!
//! Each export marshals ONE C function of `platform-wallet-ffi`
//! (`asset_lock/unfinished.rs` there; Swift counterpart
//! `ManagedPlatformWalletUnfinishedAssetLocks.swift`). Which locks are listed,
//! what takes each of them further, and which one may be acknowledged is
//! decided in `platform-wallet`. This module copies rows into a `byte[]` and
//! decides nothing.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.UnfinishedAssetLocksNative`,
//! decoded by `org.dashfoundation.dashsdk.wallet.decodeUnfinishedAssetLocks`.

use crate::pending_operations::read_id;
use crate::support::{guard, long_array, take_pwffi_error, throw_sdk_exception};
use jni::objects::{JByteArray, JClass};
use jni::sys::{jbyteArray, jint, jlong, jlongArray};
use jni::JNIEnv;
use platform_wallet_ffi::core_wallet_types::OutPointFFI;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    platform_wallet_acknowledge_unfinished_asset_lock,
    platform_wallet_refresh_unfinished_asset_locks, platform_wallet_unfinished_asset_locks,
    platform_wallet_unfinished_asset_locks_free, UnfinishedAssetLockFFI,
    UnfinishedAssetLocksRefreshFFI,
};
use std::ptr;

/// Bytes of one row in the BLOB.
const ROW_LEN: usize = 32 + 4 + 4 + 4 + 8 + 4 + 4 + 32 + 1;

/// The unfinished asset locks of the wallet, as a BLOB in Rust's order. Reads
/// only what the wallet holds. Null after throwing the platform-wallet error,
/// shifted by `PWFFI_CODE_OFFSET`.
///
/// BLOB layout, big-endian: `u32 rowCount`, then per row the layout
/// [`encode_rows`] documents.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_UnfinishedAssetLocksNative_unfinishedAssetLocks(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut rows: *mut UnfinishedAssetLockFFI = ptr::null_mut();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_unfinished_asset_locks(wallet_handle as Handle, &mut rows, &mut count)
        };
        // The FFI resets both out slots before any fallible work, so freeing
        // is safe on every path, including an error.
        let blob = if take_pwffi_error(env, result) {
            None
        } else if rows.is_null() || count == 0 {
            Some(encode_rows(&[]))
        } else {
            Some(encode_rows(unsafe {
                std::slice::from_raw_parts(rows, count)
            }))
        };
        unsafe { platform_wallet_unfinished_asset_locks_free(rows, count) };
        match blob {
            Some(blob) => env
                .byte_array_from_slice(&blob)
                .map(|a| a.into_raw())
                .unwrap_or(ptr::null_mut()),
            None => ptr::null_mut(),
        }
    })
}

/// Ask Platform about every unfinished asset lock of the wallet and store what
/// it proves. Blocks on the network. Returns the locks Platform gave no answer
/// for, as `long[2]` = `[readFailed, notServed]`; null after throwing the
/// platform-wallet error, shifted by `PWFFI_CODE_OFFSET`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_UnfinishedAssetLocksNative_refreshUnfinishedAssetLocks(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut refresh = UnfinishedAssetLocksRefreshFFI::default();
        let result = unsafe {
            platform_wallet_refresh_unfinished_asset_locks(wallet_handle as Handle, &mut refresh)
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        long_array(
            env,
            &[refresh.read_failed as jlong, refresh.not_served as jlong],
        )
    })
}

/// Record that the user agreed to pay with a new lock although the one at
/// `outpointTxid` (32 bytes, wire order) and `outpointVout` is unfinished: see
/// `platform_wallet_acknowledge_unfinished_asset_lock`, whose refusals cross
/// unchanged, shifted by `PWFFI_CODE_OFFSET`, with nothing recorded. Throws
/// code 1 for a txid of another length or a negative vout.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_UnfinishedAssetLocksNative_acknowledgeUnfinishedAssetLock(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    outpoint_txid: JByteArray,
    outpoint_vout: jint,
) {
    guard(&mut env, (), |env| {
        let Some(txid) = read_id::<32>(env, &outpoint_txid, "outpointTxid") else {
            return;
        };
        let Ok(vout) = u32::try_from(outpoint_vout) else {
            throw_sdk_exception(env, 1, "outpointVout must be non-negative");
            return;
        };
        let out_point = OutPointFFI { txid, vout };
        let result = unsafe {
            platform_wallet_acknowledge_unfinished_asset_lock(wallet_handle as Handle, &out_point)
        };
        take_pwffi_error(env, result);
    })
}

/// `rows` as the BLOB `unfinishedAssetLocks` documents, in the given order.
/// Each row, big-endian:
/// `u8[32] txid (wire order), u32 vout, u32 fundingType, u32 status,
/// u64 amountDuffs, u32 action, u32 identityIndex, u8[32] identityId,
/// u8 acknowledged`.
///
/// `action` crosses as the discriminant Rust gave it, without being matched
/// here. Which of `identityIndex` and `identityId` it uses is documented on
/// `UnfinishedAssetLockFFI`; the other one is zero.
fn encode_rows(rows: &[UnfinishedAssetLockFFI]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + rows.len() * ROW_LEN);
    out.extend_from_slice(&(rows.len() as u32).to_be_bytes());
    for row in rows {
        out.extend_from_slice(&row.out_point.txid);
        out.extend_from_slice(&row.out_point.vout.to_be_bytes());
        out.extend_from_slice(&row.funding_type.to_be_bytes());
        out.extend_from_slice(&row.status.to_be_bytes());
        out.extend_from_slice(&row.amount.to_be_bytes());
        out.extend_from_slice(&(row.action as u32).to_be_bytes());
        out.extend_from_slice(&row.identity_index.to_be_bytes());
        out.extend_from_slice(&row.identity_id);
        out.push(u8::from(row.acknowledged));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_wallet_ffi::UnfinishedAssetLockActionFFI;

    /// A registration lock to resume at slot 3, and an acknowledged top-up
    /// lock found on the chain that pays an identity.
    ///
    /// Mirrored by `UnfinishedAssetLockDecodingTest.GOLDEN_HEX` in the Kotlin
    /// SDK; change both together.
    const GOLDEN_HEX: &str = concat!(
        "00000002",
        // row 0
        "7171717171717171717171717171717171717171717171717171717171717171",
        "00000001",
        "00000000",
        "00000001",
        "00000000000f4240",
        "00000000",
        "00000003",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "00",
        // row 1
        "7272727272727272727272727272727272727272727272727272727272727272",
        "00000000",
        "00000002",
        "00000005",
        "0000000000000007",
        "00000002",
        "00000000",
        "4242424242424242424242424242424242424242424242424242424242424242",
        "01",
    );

    fn row(action: UnfinishedAssetLockActionFFI) -> UnfinishedAssetLockFFI {
        UnfinishedAssetLockFFI {
            out_point: OutPointFFI {
                txid: [0x71; 32],
                vout: 1,
            },
            funding_type: 0,
            status: 1,
            amount: 1_000_000,
            action,
            identity_index: 3,
            identity_id: [0; 32],
            acknowledged: false,
        }
    }

    #[test]
    fn should_encode_an_empty_list_as_a_zero_count() {
        assert_eq!(encode_rows(&[]), vec![0, 0, 0, 0]);
    }

    #[test]
    fn should_encode_every_field_of_each_row_in_the_given_order() {
        let blob = encode_rows(&[
            row(UnfinishedAssetLockActionFFI::RegisterIdentity),
            UnfinishedAssetLockFFI {
                out_point: OutPointFFI {
                    txid: [0x72; 32],
                    vout: 0,
                },
                funding_type: 2,
                status: 5,
                amount: 7,
                action: UnfinishedAssetLockActionFFI::TopUpIdentity,
                identity_index: 0,
                identity_id: [0x42; 32],
                acknowledged: true,
            },
        ]);
        assert_eq!(hex::encode(&blob), GOLDEN_HEX);
        assert_eq!(blob.len(), 4 + 2 * ROW_LEN);
    }

    #[test]
    fn should_send_every_action_as_the_number_rust_gave_it() {
        let action_at = 4 + 32 + 4 + 4 + 4 + 8;
        for (action, number) in [
            (UnfinishedAssetLockActionFFI::RegisterIdentity, 0u8),
            (UnfinishedAssetLockActionFFI::RegistrationSlotTaken, 1),
            (UnfinishedAssetLockActionFFI::TopUpIdentity, 2),
            (UnfinishedAssetLockActionFFI::LoadIdentity, 3),
            (UnfinishedAssetLockActionFFI::AssignRecipient, 4),
        ] {
            let blob = encode_rows(&[row(action)]);
            assert_eq!(blob[action_at..action_at + 4], [0, 0, 0, number]);
        }
    }
}
