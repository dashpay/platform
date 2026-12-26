//! FFI bindings for PlatformWalletManager's platform-address sync coordinator.

use std::os::raw::c_char;
use std::time::Duration;

use dash_sdk::platform::address_sync::AddressSyncMetrics;

use crate::error::*;
use crate::handle::*;
use crate::platform_address_types::AddressSyncConfigFFI;
use crate::runtime::{block_on_worker, ensure_not_on_runtime, runtime};
use crate::{check_ptr, unwrap_option_or_return};

/// Flattened sync metrics for one wallet result in a platform-address sync pass.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PlatformAddressSyncMetricsFFI {
    pub trunk_queries: u32,
    pub branch_queries: u32,
    pub total_elements_seen: u32,
    pub total_proof_bytes: u32,
    pub iterations: u32,
    pub compacted_queries: u32,
    pub recent_queries: u32,
    pub recent_entries_returned: u32,
    pub compacted_entries_returned: u32,
}

impl From<&AddressSyncMetrics> for PlatformAddressSyncMetricsFFI {
    fn from(metrics: &AddressSyncMetrics) -> Self {
        let clamp = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
        Self {
            trunk_queries: clamp(metrics.trunk_queries),
            branch_queries: clamp(metrics.branch_queries),
            total_elements_seen: clamp(metrics.total_elements_seen),
            total_proof_bytes: clamp(metrics.total_proof_bytes),
            iterations: clamp(metrics.iterations),
            compacted_queries: clamp(metrics.compacted_queries),
            recent_queries: clamp(metrics.recent_queries),
            recent_entries_returned: clamp(metrics.recent_entries_returned),
            compacted_entries_returned: clamp(metrics.compacted_entries_returned),
        }
    }
}

/// Per-wallet outcome from a completed platform-address sync pass.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressSyncWalletResultFFI {
    pub wallet_id: [u8; 32],
    pub success: bool,
    pub found_count: usize,
    pub absent_count: usize,
    pub checkpoint_height: u64,
    pub new_sync_height: u64,
    pub new_sync_timestamp: u64,
    pub last_known_recent_block: u64,
    pub metrics: PlatformAddressSyncMetricsFFI,
    pub error_message: *const c_char,
}

impl Default for PlatformAddressSyncWalletResultFFI {
    fn default() -> Self {
        Self {
            wallet_id: [0; 32],
            success: false,
            found_count: 0,
            absent_count: 0,
            checkpoint_height: 0,
            new_sync_height: 0,
            new_sync_timestamp: 0,
            last_known_recent_block: 0,
            metrics: PlatformAddressSyncMetricsFFI::default(),
            error_message: std::ptr::null(),
        }
    }
}

/// Start the platform-address sync manager in the background.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_start(
    handle: Handle,
) -> PlatformWalletFFIResult {
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        let _entered = runtime().enter();
        manager.platform_address_sync_arc().start();
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Stop the platform-address sync manager if it is running.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_stop(
    handle: Handle,
) -> PlatformWalletFFIResult {
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.platform_address_sync().stop();
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Whether the platform-address sync manager background loop is running.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_is_running(
    handle: Handle,
    out_running: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_running);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.platform_address_sync().is_running()
    });
    *out_running = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Whether a platform-address sync pass is currently in flight.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_is_syncing(
    handle: Handle,
    out_syncing: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_syncing);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.platform_address_sync().is_syncing()
    });
    *out_syncing = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Unix seconds of the last completed platform-address sync pass, or 0 if none ran.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_last_sync_unix_seconds(
    handle: Handle,
    out_last_sync_unix: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(out_last_sync_unix);

    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager
            .platform_address_sync()
            .last_sync_unix_seconds()
            .unwrap_or(0)
    });
    *out_last_sync_unix = unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Set the background platform-address sync interval in seconds.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_set_interval(
    handle: Handle,
    interval_seconds: u64,
) -> PlatformWalletFFIResult {
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager
            .platform_address_sync()
            .set_interval(Duration::from_secs(interval_seconds));
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Replace the shared platform-address sync config used on each pass.
///
/// Passing `config = NULL` restores the SDK defaults.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_set_config(
    handle: Handle,
    config: *const AddressSyncConfigFFI,
) -> PlatformWalletFFIResult {
    let cfg = if config.is_null() {
        None
    } else {
        Some((*config).into())
    };
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager.platform_address_sync().set_config(cfg);
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Run one platform-address sync pass across all registered wallets.
///
/// Kept with its original signature for hosts built against it; it runs the
/// pass as `platform_wallet_manager_platform_address_sync_sync_now_with_pass_id`
/// does, without reporting the pass's id.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_sync_now(
    handle: Handle,
) -> PlatformWalletFFIResult {
    platform_wallet_manager_platform_address_sync_sync_now_with_pass_id(
        handle,
        std::ptr::null_mut(),
    )
}

/// Run one platform-address sync pass across all registered wallets and
/// report the pass's id.
///
/// `out_pass_id` may be null when the caller does not want the pass's id.
/// Otherwise it receives `0` on entry, then the id of the pass this call ran,
/// the one that pass's completion event carries
/// (`EventHandlerCallbacksExtension::on_platform_address_sync_pass_completed_fn`).
/// The manager numbers its passes from 1, in the order they are admitted (the
/// background loop's and this call's alike), and never reuses a number, a
/// reset of the sync state included: a host that resets the sync state and
/// then calls this can drop every event whose id is below the one returned
/// here. On success, `0` means no pass ran because another was in flight or a
/// reset was under way.
///
/// Returns `ErrorWalletOperation` when called inside a Tokio runtime, including
/// from a callback on a runtime thread. Call from outside any Tokio runtime.
/// A panic in the pass also returns `ErrorWalletOperation` on builds where
/// panics unwind. The iOS profiles abort on panic.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_sync_now_with_pass_id(
    handle: Handle,
    out_pass_id: *mut u64,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_manager_platform_address_sync_sync_now_with_pass_id",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Some address balances may already be stored. Run the sync again.",
        || {
            if !out_pass_id.is_null() {
                *out_pass_id = 0;
            }
            if let Err(result) = ensure_not_on_runtime("platform address sync") {
                return result;
            }
            let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
                let coordinator = manager.platform_address_sync_arc();
                // Recursive GroveDB proof verification needs the worker's large stack.
                // Box the pass inside the worker so the caller's stack only holds
                // the small outer future while dispatching it.
                block_on_worker(async move { Box::pin(coordinator.sync_now()).await }).pass_id
            });
            let pass_id = unwrap_option_or_return!(option);
            if !out_pass_id.is_null() {
                *out_pass_id = pass_id;
            }
            PlatformWalletFFIResult::ok()
        },
    )
}

/// Reset the platform-address (BLAST/DIP-17) incremental-sync watermark
/// and drop every cached balance across all registered wallets, forcing
/// a full rescan on the next sync. For a host that deletes its own
/// platform address rows; to recover a wallet without deleting anything,
/// use `platform_wallet_manager_resync_wallet`.
///
/// `reset_platform_address_sync_state` quiesces the background sync loop
/// before resetting so no in-flight pass can re-write the watermark. The
/// loop is left stopped (not restarted) — the host re-arms it via
/// `..._start`, or uses one-shot `..._sync_now`, afterward.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_platform_address_sync_reset(
    handle: Handle,
) -> PlatformWalletFFIResult {
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        runtime().block_on(manager.reset_platform_address_sync_state())
    });
    let result = unwrap_option_or_return!(option);
    if let Err(e) = result {
        // An incomplete drain is surfaced with its own code so the host can distinguish
        // "callback-capable work is still running" from an ordinary reset
        // failure.
        if matches!(
            e,
            platform_wallet::PlatformWalletError::ShutdownIncomplete(_)
        ) {
            return PlatformWalletFFIResult::from(e);
        }
        return PlatformWalletFFIResult::err_from_wallet_error(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("reset_platform_address_sync_state failed: {e}"),
            &e,
        );
    }
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::PANIC_ON_NEXT_USE;
    use crate::test_fixtures::{mock_manager, mock_sdk, noop_persister};
    use platform_wallet::events::{EventHandler, PlatformEventHandler};
    use platform_wallet::{PlatformAddressSyncSummary, PlatformWalletManager};
    use std::sync::{Arc, OnceLock};
    use std::thread::{self, ThreadId};

    /// Completion runs inline in the pass, even when there are no wallets to sync.
    #[derive(Default)]
    struct PassThread(OnceLock<ThreadId>);

    impl EventHandler for PassThread {}

    impl PlatformEventHandler for PassThread {
        fn on_platform_address_sync_completed(&self, _: &PlatformAddressSyncSummary) {
            self.0.set(thread::current().id()).unwrap();
        }
    }

    #[test]
    fn should_poll_the_platform_address_sync_pass_off_the_callers_stack() {
        let pass_thread = Arc::new(PassThread::default());
        let manager = {
            let _guard = runtime().enter();
            PlatformWalletManager::new(
                Arc::new(mock_sdk()),
                Arc::new(noop_persister()),
                pass_thread.clone(),
            )
        };
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(manager);
        let result = unsafe { platform_wallet_manager_platform_address_sync_sync_now(handle) };
        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);

        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let worker = pass_thread.0.get().expect("the pass completed");
        assert_ne!(*worker, thread::current().id());
    }

    #[test]
    fn should_report_a_runtime_panic_without_a_pass_id() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let mut pass_id = u64::MAX;
        PANIC_ON_NEXT_USE.with(|flag| flag.set(true));
        let result = unsafe {
            platform_wallet_manager_platform_address_sync_sync_now_with_pass_id(
                handle,
                &mut pass_id,
            )
        };
        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert_eq!(pass_id, 0);
    }

    /// Each call runs a pass and reports its id, the manager's passes being
    /// numbered from 1; a call with a null out pointer still runs a pass and
    /// takes a number, and a failed call leaves `0` behind.
    #[test]
    fn should_report_increasing_pass_ids_and_accept_a_null_out_pointer() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let sync_now = |out_pass_id: *mut u64| {
            let result = unsafe {
                platform_wallet_manager_platform_address_sync_sync_now_with_pass_id(
                    handle,
                    out_pass_id,
                )
            };
            result.code
        };

        let mut first = u64::MAX;
        assert_eq!(sync_now(&mut first), PlatformWalletFFIResultCode::Success);
        assert_eq!(first, 1);

        let mut second = u64::MAX;
        assert_eq!(sync_now(&mut second), PlatformWalletFFIResultCode::Success);
        assert_eq!(second, 2);

        assert_eq!(
            sync_now(std::ptr::null_mut()),
            PlatformWalletFFIResultCode::Success
        );

        let mut fourth = u64::MAX;
        assert_eq!(sync_now(&mut fourth), PlatformWalletFFIResultCode::Success);
        assert_eq!(fourth, 4, "the call without an out pointer ran pass 3");

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
        let mut after_removal = u64::MAX;
        assert_ne!(
            sync_now(&mut after_removal),
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            after_removal, 0,
            "written on entry, before the handle is looked up"
        );
    }

    /// A call made on a thread that is inside a Tokio runtime is refused, and reports no pass.
    #[test]
    fn should_refuse_a_call_made_inside_a_tokio_runtime() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let mut pass_id = u64::MAX;
        let code = runtime().block_on(async {
            unsafe {
                platform_wallet_manager_platform_address_sync_sync_now_with_pass_id(
                    handle,
                    &mut pass_id,
                )
            }
            .code
        });
        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorWalletOperation);
        assert_eq!(pass_id, 0);
    }

    /// The one-argument export, kept for hosts built against it, still runs
    /// a pass: the pass takes the next number.
    #[test]
    fn should_run_a_pass_from_the_export_without_an_out_pointer() {
        let handle = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());

        let result = unsafe { platform_wallet_manager_platform_address_sync_sync_now(handle) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);

        let mut next = u64::MAX;
        let result = unsafe {
            platform_wallet_manager_platform_address_sync_sync_now_with_pass_id(handle, &mut next)
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(next, 2, "the one-argument export ran pass 1");

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }
}
