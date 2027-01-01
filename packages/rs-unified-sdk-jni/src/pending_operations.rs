//! JNI exports for the pending operations of a wallet: the operations that
//! were sent with an outcome the wallet does not know yet, and the ones it
//! closed lately.
//!
//! Each export marshals ONE C function of `platform-wallet-ffi`
//! (`pending_operations.rs` there; Swift counterpart
//! `PlatformWalletManagerPendingOperations.swift`). Everything a host shows
//! or decides from is decided in `platform-wallet`: whether an operation is
//! still open, whether the wallet stopped sending it again, whether the user
//! may give up on it. This module copies rows into a `byte[]` and decides
//! nothing.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.PendingOperationsNative`,
//! decoded by `org.dashfoundation.dashsdk.wallet.decodePendingOperations`.

use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
use jni::objects::{JByteArray, JClass};
use jni::sys::{jboolean, jbyteArray, jint, jlong};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    platform_wallet_manager_abandon_pending_operation,
    platform_wallet_manager_pending_operation_store_status,
    platform_wallet_manager_pending_operations, platform_wallet_pending_operations_free,
    PendingOperationFFI, PendingOperationStoreStatusFFI,
};
use std::ptr;

/// Bytes one row takes at most in the BLOB.
const ROW_MAX_LEN: usize = 16 + 32 + 4 + 2 + 32 + 32 + 4 + 8 + 4 + 4 + 8 + 1 + 8 + 1 + 8 + 4;

/// Every pending operation of the wallet `walletId` (32 bytes) the store
/// holds, as a BLOB in Rust's order (oldest first). Null after throwing: an
/// id of the wrong length (code 1), or the platform-wallet error of the
/// read, shifted by `PWFFI_CODE_OFFSET`.
///
/// BLOB layout, big-endian: `u32 rowCount`, then per row the layout
/// [`encode_row`] documents.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PendingOperationsNative_pendingOperations(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wallet_id) = read_id::<32>(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut rows: *mut PendingOperationFFI = ptr::null_mut();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_manager_pending_operations(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                &mut rows,
                &mut count,
            )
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
        unsafe { platform_wallet_pending_operations_free(rows, count) };
        match blob {
            Some(blob) => env
                .byte_array_from_slice(&blob)
                .map(|a| a.into_raw())
                .unwrap_or(ptr::null_mut()),
            None => ptr::null_mut(),
        }
    })
}

/// Give up on the pending operation `operationId` (16 bytes) of the wallet
/// `walletId` (32 bytes). Not a cancel: see
/// `platform_wallet_manager_abandon_pending_operation`. Throws the
/// platform-wallet error of a refusal, shifted by `PWFFI_CODE_OFFSET`; a
/// refusal changes nothing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PendingOperationsNative_abandonPendingOperation(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    operation_id: JByteArray,
    acknowledge_possible_execution: jboolean,
) {
    guard(&mut env, (), |env| {
        let Some(wallet_id) = read_id::<32>(env, &wallet_id, "walletId") else {
            return;
        };
        let Some(operation_id) = read_id::<16>(env, &operation_id, "operationId") else {
            return;
        };
        let result = unsafe {
            platform_wallet_manager_abandon_pending_operation(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                operation_id.as_ptr(),
                acknowledge_possible_execution != 0,
            )
        };
        take_pwffi_error(env, result);
    })
}

/// Where the manager keeps its pending operations, as the discriminant of
/// `PendingOperationStoreStatusFFI`. `-1` after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PendingOperationsNative_pendingOperationStoreStatus(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jint {
    guard(&mut env, -1, |env| {
        let mut status = PendingOperationStoreStatusFFI::InMemory;
        let result = unsafe {
            platform_wallet_manager_pending_operation_store_status(
                manager_handle as Handle,
                &mut status,
            )
        };
        if take_pwffi_error(env, result) {
            return -1;
        }
        status as jint
    })
}

/// An id of exactly `N` bytes, or `None` after throwing code 1.
pub(crate) fn read_id<const N: usize>(
    env: &mut JNIEnv,
    value: &JByteArray,
    name: &str,
) -> Option<[u8; N]> {
    if value.is_null() {
        throw_sdk_exception(env, 1, &format!("{name} must not be null"));
        return None;
    }
    // A failed read is thrown as code 1 too, so an export never returns
    // without either a value or a pending exception.
    let bytes = match env.convert_byte_array(value) {
        Ok(bytes) => bytes,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{name} byte[] could not be read"));
            return None;
        }
    };
    match <[u8; N]>::try_from(bytes.as_slice()) {
        Ok(id) => Some(id),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("{name} must be {N} bytes, got {}", bytes.len()),
            );
            None
        }
    }
}

/// Append one row, big-endian:
/// `u8[16] id, u8[32] walletId, u32 kind, u16 kindTag, u8[32] identityId,
/// u8[32] counterpartyId, u32 status, u64 height, u32 errorCode, u8 isOpen,
/// u8 outcomeApplied, u8 isStalled, u8 canAbandon, u64 createdAt,
/// u8 hasLastAttemptAt [u64 lastAttemptAt], u8 hasClosedAt [u64 closedAt],
/// u32 rebroadcasts`.
/// A bracketed value is present only when its flag is 1. `identityId` and
/// `counterpartyId` are zeros for a kind that has none.
///
/// The layout carries no version: this library and the Kotlin decoder are
/// built and shipped together. The shortest row is longer than the longest
/// one without `counterpartyId` was, so a decoder of the other layout finds
/// too few or too many bytes and refuses the list instead of misreading it.
///
/// `kind` and `status` cross as the discriminants Rust gave them, without
/// being matched here, so a kind or status a newer wallet adds reaches
/// Kotlin as its number and Kotlin shows it as unknown.
pub(crate) fn encode_row(out: &mut Vec<u8>, row: &PendingOperationFFI) {
    out.extend_from_slice(&row.id);
    out.extend_from_slice(&row.wallet_id);
    out.extend_from_slice(&(row.kind as u32).to_be_bytes());
    out.extend_from_slice(&row.kind_tag.to_be_bytes());
    out.extend_from_slice(&row.identity_id);
    out.extend_from_slice(&row.counterparty_id);
    out.extend_from_slice(&(row.status as u32).to_be_bytes());
    out.extend_from_slice(&row.height.to_be_bytes());
    out.extend_from_slice(&row.error_code.to_be_bytes());
    out.push(u8::from(row.is_open));
    out.push(u8::from(row.outcome_applied));
    out.push(u8::from(row.is_stalled));
    out.push(u8::from(row.can_abandon));
    out.extend_from_slice(&row.created_at.to_be_bytes());
    out.push(u8::from(row.has_last_attempt_at));
    if row.has_last_attempt_at {
        out.extend_from_slice(&row.last_attempt_at.to_be_bytes());
    }
    out.push(u8::from(row.has_closed_at));
    if row.has_closed_at {
        out.extend_from_slice(&row.closed_at.to_be_bytes());
    }
    out.extend_from_slice(&row.rebroadcasts.to_be_bytes());
}

/// One row alone, without a count: what the resolved event carries.
pub(crate) fn encode_single_row(row: &PendingOperationFFI) -> Vec<u8> {
    let mut out = Vec::with_capacity(ROW_MAX_LEN);
    encode_row(&mut out, row);
    out
}

/// `rows` as the BLOB `pendingOperations` documents, in the given order.
fn encode_rows(rows: &[PendingOperationFFI]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + rows.len() * ROW_MAX_LEN);
    out.extend_from_slice(&(rows.len() as u32).to_be_bytes());
    for row in rows {
        encode_row(&mut out, row);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_wallet_ffi::{PendingOperationKindFFI, PendingOperationStatusFFI};

    /// The four rows of the golden BLOB: an open, stalled top-up that was
    /// sent; a closed one that failed and was paid for; an unreadable row of
    /// a kind this build does not know; and a credit transfer that executed,
    /// the one kind with a counterparty.
    ///
    /// Mirrored by `PendingOperationDecodingTest.GOLDEN_HEX` in the Kotlin
    /// SDK; change both together.
    const GOLDEN_HEX: &str = concat!(
        "00000004",
        // row 0
        "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
        "0101010101010101010101010101010101010101010101010101010101010101",
        "00000001",
        "0000",
        "0202020202020202020202020202020202020202020202020202020202020202",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "00000001",
        "0000000000000000",
        "00000000",
        "01",
        "00",
        "01",
        "01",
        "000000006553f100",
        "01",
        "000000006553f200",
        "00",
        "00000003",
        // row 1
        "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
        "0101010101010101010101010101010101010101010101010101010101010101",
        "00000001",
        "0000",
        "0202020202020202020202020202020202020202020202020202020202020202",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "00000003",
        "00000000000004d2",
        "00009c41",
        "00",
        "01",
        "00",
        "00",
        "0000000000000001",
        "00",
        "01",
        "0000000000000002",
        "00000000",
        // row 2
        "0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c",
        "0101010101010101010101010101010101010101010101010101010101010101",
        "00000000",
        "0009",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "00000007",
        "0000000000000000",
        "00000000",
        "01",
        "00",
        "00",
        "00",
        "0000000000000005",
        "00",
        "00",
        "00000000",
        // row 3
        "0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d",
        "0101010101010101010101010101010101010101010101010101010101010101",
        "00000010",
        "0000",
        "0202020202020202020202020202020202020202020202020202020202020202",
        "0303030303030303030303030303030303030303030303030303030303030303",
        "00000002",
        "000000000000004d",
        "00000000",
        "00",
        "01",
        "00",
        "00",
        "0000000000000006",
        "01",
        "0000000000000007",
        "01",
        "0000000000000008",
        "00000000",
    );

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn top_up(id: u8) -> PendingOperationFFI {
        PendingOperationFFI {
            id: [id; 16],
            wallet_id: [1; 32],
            kind: PendingOperationKindFFI::IdentityTopUpFromAddresses,
            identity_id: [2; 32],
            status: PendingOperationStatusFFI::Dispatched,
            is_open: true,
            // A field of the row that the BLOB does not carry needs no line
            // here.
            ..Default::default()
        }
    }

    fn golden_rows() -> [PendingOperationFFI; 4] {
        [
            PendingOperationFFI {
                is_stalled: true,
                can_abandon: true,
                created_at: 1_700_000_000,
                has_last_attempt_at: true,
                last_attempt_at: 1_700_000_256,
                rebroadcasts: 3,
                ..top_up(0x0a)
            },
            PendingOperationFFI {
                status: PendingOperationStatusFFI::FailedPaid,
                height: 1234,
                error_code: 40001,
                is_open: false,
                outcome_applied: true,
                created_at: 1,
                has_closed_at: true,
                closed_at: 2,
                ..top_up(0x0b)
            },
            PendingOperationFFI {
                kind: PendingOperationKindFFI::Unknown,
                kind_tag: 9,
                identity_id: [0; 32],
                status: PendingOperationStatusFFI::Unreadable,
                created_at: 5,
                ..top_up(0x0c)
            },
            PendingOperationFFI {
                kind: PendingOperationKindFFI::IdentityCreditTransfer,
                counterparty_id: [3; 32],
                status: PendingOperationStatusFFI::Landed,
                height: 77,
                is_open: false,
                outcome_applied: true,
                created_at: 6,
                has_last_attempt_at: true,
                last_attempt_at: 7,
                has_closed_at: true,
                closed_at: 8,
                ..top_up(0x0d)
            },
        ]
    }

    #[test]
    fn should_encode_an_empty_list_as_a_zero_count() {
        assert_eq!(encode_rows(&[]), vec![0, 0, 0, 0]);
    }

    #[test]
    fn should_encode_rows_in_the_given_order_with_every_optional_gated_by_its_flag() {
        assert_eq!(hex(&encode_rows(&golden_rows())), GOLDEN_HEX);
    }

    #[test]
    fn should_encode_the_event_row_as_the_list_row_without_a_count() {
        let rows = golden_rows();
        let listed = encode_rows(&rows[..1]);
        assert_eq!(encode_single_row(&rows[0]), listed[4..]);
    }

    #[test]
    fn should_not_write_a_time_whose_flag_is_clear() {
        // The fields hold values, the flags say they are not set.
        let row = PendingOperationFFI {
            last_attempt_at: 77,
            closed_at: 88,
            ..top_up(1)
        };
        let with_times = PendingOperationFFI {
            has_last_attempt_at: true,
            has_closed_at: true,
            ..row
        };
        assert_eq!(
            encode_single_row(&with_times).len(),
            encode_single_row(&row).len() + 16
        );
        assert_eq!(encode_single_row(&with_times).len(), ROW_MAX_LEN);
    }

    /// `decodePendingOperations` branches on these numbers.
    #[test]
    fn should_send_every_kind_as_the_number_rust_gave_it() {
        let kind_at = 16 + 32;
        for (kind, number) in [
            (PendingOperationKindFFI::Unknown, 0u8),
            (PendingOperationKindFFI::IdentityTopUpFromAddresses, 1),
            (PendingOperationKindFFI::IdentityCreditWithdrawal, 2),
            (PendingOperationKindFFI::IdentityCreditTransfer, 16),
            (
                PendingOperationKindFFI::IdentityCreditTransferToAddresses,
                17,
            ),
            (PendingOperationKindFFI::AddressFundsTransfer, 19),
            (PendingOperationKindFFI::AddressCreditWithdrawal, 20),
            (PendingOperationKindFFI::ShieldFromAddresses, 21),
            (PendingOperationKindFFI::ShieldFromIdentity, 23),
        ] {
            let blob = encode_single_row(&PendingOperationFFI { kind, ..top_up(1) });
            assert_eq!(blob[kind_at..kind_at + 4], [0, 0, 0, number]);
        }
    }

    #[test]
    fn should_send_every_status_as_the_number_rust_gave_it() {
        let status_at = 16 + 32 + 4 + 2 + 32 + 32;
        for (status, number) in [
            (PendingOperationStatusFFI::Recorded, 0u8),
            (PendingOperationStatusFFI::Dispatched, 1),
            (PendingOperationStatusFFI::Landed, 2),
            (PendingOperationStatusFFI::FailedPaid, 3),
            (PendingOperationStatusFFI::CannotLand, 4),
            (PendingOperationStatusFFI::Unattributed, 5),
            (PendingOperationStatusFFI::Abandoned, 6),
            (PendingOperationStatusFFI::Unreadable, 7),
        ] {
            let blob = encode_single_row(&PendingOperationFFI {
                status,
                ..top_up(1)
            });
            assert_eq!(blob[status_at..status_at + 4], [0, 0, 0, number]);
        }
    }
}
