//! FFI helpers for address-funding fee estimates.

use platform_wallet::wallet::platform_addresses::address_funding_fee_reserve;

use crate::check_ptr;
use crate::error::*;
use crate::handle::{Handle, PLATFORM_WALLET_MANAGER_STORAGE};

/// Estimate the address funding reserve in credits before building a Core lock.
/// Includes the archive charge for a ChainLock and full key-hash witnesses
/// where enabled. A larger InstantSend proof can require waiting for ChainLock.
/// For a funding without a raised Platform fee, which no funding export takes;
/// from protocol version 16 it leaves room for the percent each ChainLock retry
/// adds to the fee increase.
/// This estimate excludes the principal and performs no network request.
///
/// # Safety
/// `out_fee` must point to 8 writable bytes (a `u64`).
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_address_funding_estimate_fee(
    handle: Handle,
    input_count: usize,
    output_count: usize,
    out_fee: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(out_fee);

    let Some(platform_version) =
        PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| manager.sdk().version())
    else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            format!("invalid manager handle: {handle}"),
        );
    };

    *out_fee = match address_funding_fee_reserve(input_count, output_count, 0, platform_version) {
        Ok(fee) => fee,
        Err(error) => return error.into(),
    };
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::platform::transition::asset_lock_submission::highest_cl_height_retry_fee_increase;
    use dpp::fee::min_fee_with_user_fee_increase::min_fee_with_user_fee_increase;

    unsafe extern "C" fn begin_changeset(
        _context: *mut std::os::raw::c_void,
        _wallet_id: *const u8,
    ) -> i32 {
        0
    }

    unsafe extern "C" fn end_changeset(
        _context: *mut std::os::raw::c_void,
        _wallet_id: *const u8,
        _success: bool,
    ) -> i32 {
        0
    }

    fn create_mock_manager(protocol_version: u32) -> Handle {
        let version =
            dpp::version::PlatformVersion::get(protocol_version).expect("protocol version");
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(version)
            .build()
            .expect("mock sdk");
        let persistence = crate::persistence::PersistenceCallbacks {
            on_changeset_begin_fn: Some(begin_changeset),
            on_changeset_end_fn: Some(end_changeset),
            ..Default::default()
        };
        let events = crate::event_handler::EventHandlerCallbacks {
            context: std::ptr::null_mut(),
            on_wallet_event_fn: None,
            on_error_fn: None,
            on_platform_address_sync_completed_fn: None,
            on_shielded_sync_completed_fn: None,
            on_shielded_sync_progress_fn: None,
            on_shielded_tree_progress_fn: None,
            release_fn: None,
        };
        let mut handle: Handle = 0;
        let result = unsafe {
            crate::manager::platform_wallet_manager_create(
                &sdk as *const dash_sdk::Sdk as *const std::os::raw::c_void,
                &persistence,
                &events,
                &mut handle,
            )
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        handle
    }

    #[test]
    fn should_estimate_address_funding_with_archive() {
        unsafe {
            let handle =
                create_mock_manager(dpp::version::LATEST_PLATFORM_VERSION.protocol_version);
            let mut fee: u64 = 0;

            let result = platform_wallet_address_funding_estimate_fee(handle, 0, 2, &mut fee);

            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            let minimum_of_the_last_retry = min_fee_with_user_fee_increase(
                62_000_000,
                highest_cl_height_retry_fee_increase(0),
                dpp::version::LATEST_PLATFORM_VERSION,
            )
            .unwrap();
            assert!(fee > minimum_of_the_last_retry, "no archive fee in {fee}");

            let destroy = crate::manager::platform_wallet_manager_destroy(handle);
            assert_eq!(destroy.code, PlatformWalletFFIResultCode::Success);
        }
    }

    #[test]
    fn estimate_fee_preserves_one_output_minimum_for_zero_outputs() {
        unsafe {
            let handle =
                create_mock_manager(dpp::version::LATEST_PLATFORM_VERSION.protocol_version);
            let mut fee: u64 = 0;

            let result = platform_wallet_address_funding_estimate_fee(handle, 0, 0, &mut fee);

            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(
                fee,
                address_funding_fee_reserve(0, 1, 0, dpp::version::PlatformVersion::latest())
                    .unwrap()
            );

            let destroy = crate::manager::platform_wallet_manager_destroy(handle);
            assert_eq!(destroy.code, PlatformWalletFFIResultCode::Success);
        }
    }

    #[test]
    fn should_keep_the_pv15_count_floor() {
        unsafe {
            let handle = create_mock_manager(15);
            let mut fee = 0;
            let result = platform_wallet_address_funding_estimate_fee(handle, 0, 2, &mut fee);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(fee, 62_000_000);
            let destroy = crate::manager::platform_wallet_manager_destroy(handle);
            assert_eq!(destroy.code, PlatformWalletFFIResultCode::Success);
        }
    }

    #[test]
    fn estimate_fee_rejects_unknown_manager_handle() {
        unsafe {
            let mut fee: u64 = 0;
            let result = platform_wallet_address_funding_estimate_fee(0, 0, 2, &mut fee);

            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        }
    }

    #[test]
    fn estimate_fee_rejects_null_out_pointer() {
        unsafe {
            let result =
                platform_wallet_address_funding_estimate_fee(0, 0, 2, std::ptr::null_mut());

            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }
}
