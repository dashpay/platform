//! FFI binding for why an asset lock an earlier process left unfinished still has no proof.
//!
//! The wallet finishes such locks by itself and decides the reason; it is copied here.

use platform_wallet::AssetLockStuckReason;

use crate::core_wallet_types::OutPointFFI;
use crate::error::{catch_panic_to_code, PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use crate::handle::{Handle, PLATFORM_WALLET_STORAGE};
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};

/// Why the wallet's last attempt to finish an asset lock left it without a
/// proof.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockStuckReasonFFI {
    /// The wallet knows of nothing wrong with the lock: it is settled, it was
    /// built since the wallet was loaded, it was not tried yet, or it was sent
    /// and waits for its proof. Also for a lock the wallet does not track.
    None = 0,
    /// The wallet has no connection to the Core network. It sends the lock
    /// once it has one.
    NotConnected = 1,
    /// Another confirmed transaction spends one of the lock's coins, so the
    /// lock may never confirm. The wallet keeps trying.
    InputContested = 2,
    /// The transaction spends more inputs than Platform accepts, so the
    /// wallet does not send it.
    TooManyInputs = 3,
    /// The transaction could not be sent again, and whether an earlier send
    /// reached the network is not known. The wallet keeps trying.
    SendUnconfirmed = 4,
    /// Platform would not credit what the lock pays, so the wallet does not
    /// send it by itself. Only a resume the user asks for can.
    NotCredited = 5,
    /// The attempt failed otherwise. The wallet keeps trying.
    Other = 6,
    /// The lock holds less than a new identity needs now, so the wallet does
    /// not send it, and keeps its coins for it. The user can give it up and
    /// have them back (`platform_wallet_give_up_unsent_asset_lock`). Only a
    /// resume the user asks for, with keys the lock covers, sends it.
    BelowMinimum = 7,
}

impl From<Option<AssetLockStuckReason>> for AssetLockStuckReasonFFI {
    fn from(reason: Option<AssetLockStuckReason>) -> Self {
        match reason {
            None => Self::None,
            Some(AssetLockStuckReason::NotConnected) => Self::NotConnected,
            Some(AssetLockStuckReason::InputContested) => Self::InputContested,
            Some(AssetLockStuckReason::TooManyInputs) => Self::TooManyInputs,
            Some(AssetLockStuckReason::SendUnconfirmed) => Self::SendUnconfirmed,
            Some(AssetLockStuckReason::NotCredited) => Self::NotCredited,
            Some(AssetLockStuckReason::Other) => Self::Other,
            Some(AssetLockStuckReason::BelowMinimum) => Self::BelowMinimum,
        }
    }
}

/// Why the asset lock at `out_point` still has no proof, for a lock of any
/// type that the wallet was loaded with (0=Built or 1=Broadcast). The wallet
/// finishes these by itself, with no call from the host, and keeps the reason
/// of its last attempt in memory. Reads only what the wallet holds.
///
/// # Safety
/// `out_point` must be null or point at a readable `OutPointFFI`, and
/// `out_reason`, when not null, must be valid and writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_asset_lock_stuck_reason(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    out_reason: *mut AssetLockStuckReasonFFI,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_asset_lock_stuck_reason",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was changed; read the reason again.",
        || {
            check_ptr!(out_reason);
            unsafe { *out_reason = AssetLockStuckReasonFFI::None };
            check_ptr!(out_point);
            unwrap_result_or_return!(ensure_not_on_runtime("the asset lock stuck reason read"));
            let out_point = dashcore::OutPoint::from(unsafe { &*out_point });
            let asset_locks = unwrap_option_or_return!(PLATFORM_WALLET_STORAGE
                .with_item(wallet_handle, |wallet| wallet.asset_locks().clone()));
            let reason =
                block_on_worker(
                    async move { asset_locks.asset_lock_stuck_reason(&out_point).await },
                );
            unsafe { *out_reason = reason.into() };
            PlatformWalletFFIResult::ok()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::super::unfinished::tests::{out_point, wallet_with_a_lock};
    use super::*;
    use std::ptr;

    fn read(handle: Handle, out_point: &OutPointFFI) -> AssetLockStuckReasonFFI {
        let mut reason = AssetLockStuckReasonFFI::Other;
        let result =
            unsafe { platform_wallet_asset_lock_stuck_reason(handle, out_point, &mut reason) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        reason
    }

    #[test]
    fn should_hand_c_the_reason_of_the_lock_it_asks_about_and_none_for_any_other() {
        let (handle, _manager) = wallet_with_a_lock();
        let lock = OutPointFFI::from(&out_point());
        let unknown = OutPointFFI {
            vout: lock.vout + 1,
            ..lock
        };
        assert_eq!(read(handle, &lock), AssetLockStuckReasonFFI::None);

        for (reason, expected) in [
            (AssetLockStuckReason::NotConnected, 1),
            (AssetLockStuckReason::InputContested, 2),
            (AssetLockStuckReason::TooManyInputs, 3),
            (AssetLockStuckReason::SendUnconfirmed, 4),
            (AssetLockStuckReason::NotCredited, 5),
            (AssetLockStuckReason::Other, 6),
        ] {
            PLATFORM_WALLET_STORAGE.with_item(handle, |wallet| {
                wallet
                    .asset_locks()
                    .set_asset_lock_stuck_reason_for_test(out_point(), reason)
            });
            assert_eq!(read(handle, &lock) as u32, expected, "{reason:?}");
            assert_eq!(read(handle, &unknown), AssetLockStuckReasonFFI::None);
        }
        // Not for this lock, which was sent: its reason stands only while it is not.
        let below = AssetLockStuckReason::BelowMinimum;
        PLATFORM_WALLET_STORAGE.with_item(handle, |wallet| {
            wallet
                .asset_locks()
                .set_asset_lock_stuck_reason_for_test(out_point(), below)
        });
        assert_eq!(read(handle, &lock), AssetLockStuckReasonFFI::None);
        assert_eq!(AssetLockStuckReasonFFI::from(Some(below)) as u32, 7);
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_refuse_a_null_pointer_or_an_unknown_wallet_and_name_no_reason() {
        let lock = OutPointFFI::from(&out_point());
        let mut reason = AssetLockStuckReasonFFI::Other;
        unsafe {
            assert_eq!(
                platform_wallet_asset_lock_stuck_reason(Handle::MAX, &lock, ptr::null_mut()).code,
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            assert_eq!(
                platform_wallet_asset_lock_stuck_reason(Handle::MAX, ptr::null(), &mut reason).code,
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            assert_eq!(
                platform_wallet_asset_lock_stuck_reason(Handle::MAX, &lock, &mut reason).code,
                PlatformWalletFFIResultCode::NotFound
            );
        }
        assert_eq!(reason, AssetLockStuckReasonFFI::None);
    }
}
