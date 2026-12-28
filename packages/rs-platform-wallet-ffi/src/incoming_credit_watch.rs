//! FFI bindings for PlatformWalletManager's incoming credit watch: the switch that records
//! the credit transfers to the wallets' identities.

use std::sync::Arc;

use crate::error::*;
use crate::handle::*;
use crate::runtime::runtime;
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};

/// Record the credit transfers to the wallets' identities, or stop. Off by default.
///
/// The contract, including what the subscription reveals to nodes and the order of a
/// removal, is on `IncomingCreditWatch::set_record_incoming_credits` and
/// `IncomingCreditChangeSet`. Enabling is refused on an SDK that does not verify proofs and
/// on a manager that is shutting down; nothing is recorded while the host has not wired the
/// incoming credit persistence callbacks.
///
/// Turning it off waits for a store of the watch under way, so never call this from a
/// persistence callback, nor from a thread such a callback waits for.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_incoming_credit_watch_set_record_incoming_credits(
    handle: Handle,
    enabled: bool,
) -> PlatformWalletFFIResult {
    // Taken out of the handle storage first: a store the switch waits for may
    // call back into an export that needs the storage.
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        Arc::clone(manager.incoming_credit_watch())
    });
    let watch = unwrap_option_or_return!(option);
    // Enabling spawns the watch's thread on the current runtime.
    let _entered = runtime().enter();
    unwrap_result_or_return!(watch.set_record_incoming_credits(enabled));
    PlatformWalletFFIResult::ok()
}

/// Whether recording is switched on and the watch runs. It does not say that anything is
/// stored: nothing is for a host that has not wired the persistence callbacks. See
/// [`platform_wallet_manager_incoming_credit_watch_set_record_incoming_credits`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_incoming_credit_watch_records_incoming_credits(
    handle: Handle,
    out_enabled: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_enabled);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.incoming_credit_watch().records_incoming_credits()
    });
    *out_enabled = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::{mock_manager, mock_manager_over, noop_persister};

    fn records(handle: Handle) -> (PlatformWalletFFIResultCode, bool) {
        let mut enabled = true;
        let result = unsafe {
            platform_wallet_manager_incoming_credit_watch_records_incoming_credits(
                handle,
                &mut enabled,
            )
        };
        (result.code, enabled)
    }

    fn set_record(handle: Handle, enabled: bool) -> PlatformWalletFFIResultCode {
        unsafe {
            platform_wallet_manager_incoming_credit_watch_set_record_incoming_credits(
                handle, enabled,
            )
        }
        .code
    }

    /// Called from a plain thread with no runtime entered, as a host does.
    #[test]
    fn should_record_incoming_credits_only_while_turned_on() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());

        assert_eq!(
            records(handle),
            (PlatformWalletFFIResultCode::Success, false)
        );
        for enabled in [true, false] {
            assert_eq!(
                set_record(handle, enabled),
                PlatformWalletFFIResultCode::Success
            );
            assert_eq!(
                records(handle),
                (PlatformWalletFFIResultCode::Success, enabled)
            );
        }

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    #[test]
    fn should_surface_a_refusal_and_stay_off() {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_proofs(false)
            .build()
            .expect("mock sdk");
        let handle =
            PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager_over(sdk, noop_persister()));

        assert_eq!(
            set_record(handle, true),
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(
            records(handle),
            (PlatformWalletFFIResultCode::Success, false)
        );

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    #[test]
    fn should_refuse_a_null_out_pointer_and_an_unknown_handle() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let result = unsafe {
            platform_wallet_manager_incoming_credit_watch_records_incoming_credits(
                handle,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);

        assert_eq!(
            records(handle),
            (PlatformWalletFFIResultCode::NotFound, true)
        );
        assert_eq!(
            set_record(handle, true),
            PlatformWalletFFIResultCode::NotFound
        );
    }
}
