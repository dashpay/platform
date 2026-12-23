//! FFI bindings for PlatformWalletManager's state transition watch: the subscription that
//! wakes the platform address and DashPay sync coordinators on a match, so their timers are
//! only a backstop while it streams.

use crate::error::*;
use crate::handle::*;
use crate::{check_ptr, unwrap_option_or_return};

/// Whether the state transition watch's thread runs. The platform address and DashPay sync
/// coordinators start it when their loops start.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_state_transition_watch_is_running(
    handle: Handle,
    out_running: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_running);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.state_transition_watch().is_running()
    });
    *out_running = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Whether a working stream covers at least one running sync coordinator, whose timer is
/// then only a backstop.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_state_transition_watch_is_streaming(
    handle: Handle,
    out_streaming: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_streaming);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.state_transition_watch().is_streaming()
    });
    *out_streaming = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Stream the wallets' platform addresses too, so platform address sync runs on a match and
/// polls only as a backstop. Off by default.
///
/// **What it reveals:** the subscription names every address a wallet has derived, used or
/// not, in one request to each node it streams from (two by default), for as long as it
/// runs, so those nodes learn which addresses belong together. Platform address sync on its
/// own reads balances in chunks of the address tree that hide each address among others, and
/// names an address only when it spends from it. Turn this on only where faster balance
/// updates are worth that.
///
/// **What it does not show at once:** a transition that failed is never delivered, though it
/// can still change an address's balance. One spending from the address takes its fee from
/// it, which only a transition signed with the address's key can do: this wallet's own, or
/// another holding the same keys. A failed identity creation from the shielded pool credits
/// the fallback address it names. The backstop pass shows either within the backstop
/// interval: two minutes, or the coordinator's interval when that is longer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_state_transition_watch_set_stream_platform_addresses(
    handle: Handle,
    enabled: bool,
) -> PlatformWalletFFIResult {
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager
            .state_transition_watch()
            .set_stream_platform_addresses(enabled);
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Whether the wallets' platform addresses are streamed; see
/// [`platform_wallet_manager_state_transition_watch_set_stream_platform_addresses`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_state_transition_watch_streams_platform_addresses(
    handle: Handle,
    out_enabled: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_enabled);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager
            .state_transition_watch()
            .streams_platform_addresses()
    });
    *out_enabled = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::mock_manager;

    fn streams_platform_addresses(handle: Handle) -> (PlatformWalletFFIResultCode, bool) {
        let mut enabled = true;
        let result = unsafe {
            platform_wallet_manager_state_transition_watch_streams_platform_addresses(
                handle,
                &mut enabled,
            )
        };
        (result.code, enabled)
    }

    fn set_stream_platform_addresses(handle: Handle, enabled: bool) -> PlatformWalletFFIResultCode {
        unsafe {
            platform_wallet_manager_state_transition_watch_set_stream_platform_addresses(
                handle, enabled,
            )
        }
        .code
    }

    /// Streaming the addresses is off until the host turns it on, and the setting reads back
    /// as it was last set.
    #[test]
    fn should_stream_platform_addresses_only_once_turned_on() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());

        assert_eq!(
            streams_platform_addresses(handle),
            (PlatformWalletFFIResultCode::Success, false)
        );

        assert_eq!(
            set_stream_platform_addresses(handle, true),
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            streams_platform_addresses(handle),
            (PlatformWalletFFIResultCode::Success, true)
        );

        assert_eq!(
            set_stream_platform_addresses(handle, false),
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            streams_platform_addresses(handle),
            (PlatformWalletFFIResultCode::Success, false)
        );

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    /// A manager whose coordinators never started has no watch thread and no stream.
    #[test]
    fn should_report_a_watch_that_is_not_running_or_streaming() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());

        let mut running = true;
        let result = unsafe {
            platform_wallet_manager_state_transition_watch_is_running(handle, &mut running)
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(!running);

        let mut streaming = true;
        let result = unsafe {
            platform_wallet_manager_state_transition_watch_is_streaming(handle, &mut streaming)
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(!streaming);

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    /// Every export refuses a null out pointer and a handle that names no manager, and
    /// leaves the out value alone when it fails.
    #[test]
    fn should_refuse_a_null_out_pointer_and_an_unknown_handle() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);

        type Read = unsafe extern "C" fn(Handle, *mut bool) -> PlatformWalletFFIResult;
        let reads: [(&str, Read); 3] = [
            (
                "is_running",
                platform_wallet_manager_state_transition_watch_is_running,
            ),
            (
                "is_streaming",
                platform_wallet_manager_state_transition_watch_is_streaming,
            ),
            (
                "streams_platform_addresses",
                platform_wallet_manager_state_transition_watch_streams_platform_addresses,
            ),
        ];
        for (name, read) in reads {
            let result = unsafe { read(handle, std::ptr::null_mut()) };
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "{name}"
            );

            let mut value = true;
            let result = unsafe { read(handle, &mut value) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound, "{name}");
            assert!(value, "{name} leaves the out value alone");
        }

        assert_eq!(
            set_stream_platform_addresses(handle, true),
            PlatformWalletFFIResultCode::NotFound
        );
    }
}
