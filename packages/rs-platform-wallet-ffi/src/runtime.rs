//! Shared tokio runtime for blocking on async wallet operations.
//!
//! ## Stack size
//!
//! iOS dispatch/concurrency worker threads default to ~512 KB of stack.
//! Proof verification in `rs-drive` recurses through GroveDB deeply
//! enough to blow past that — we've seen `EXC_BAD_ACCESS` at
//! `verify_state_transition_was_executed_with_proof`'s function
//! prologue, which is the classic fingerprint of a stack-guard hit.
//! Android is the same case: a Kotlin `Dispatchers.IO` thread has about
//! 1 MiB, and an unoptimized wallet create polled on one overflowed it
//! (dashpay/platform#6020).
//!
//! Two mitigations together:
//!
//! 1. Configure the worker-thread stack to 8 MB (matches what rs-sdk
//!    uses internally for similar reasons).
//! 2. Dispatch the heavy async work onto a worker via
//!    [`block_on_worker`] instead of polling directly on the
//!    (small-stacked) calling thread. `block_on` itself still runs
//!    on the caller, but it parks almost immediately — all the
//!    compute happens on the tokio worker.

use crate::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};

/// Worker thread stack size for the shared runtime. 8 MB gives proof
/// verification + GroveDB comfortable headroom without meaningfully
/// affecting memory footprint (we spin up a small number of workers).
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Refuse `operation` when the calling thread is already inside a tokio
/// runtime, as it is in a callback the wallet invokes (the shielded
/// balance, sync progress and persistence callbacks run on this crate's
/// runtime). An export that blocks on the runtime would panic there, and
/// the iOS profiles build with `panic = "abort"`. The check is conservative:
/// any Tokio handle refuses, a `spawn_blocking` thread's included. The caller
/// moves the call to a thread outside any Tokio runtime.
pub(crate) fn ensure_not_on_runtime(operation: &str) -> Result<(), PlatformWalletFFIResult> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!(
                "{operation} cannot block inside a Tokio runtime context; call it from a \
                 thread outside any Tokio runtime"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Makes this thread's next [`runtime`] call panic, so a test can drive a
    /// panic through an export.
    pub(crate) static PANIC_ON_NEXT_USE: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// Get the shared tokio runtime.
///
/// All async FFI functions use this runtime. Prefer
/// [`block_on_worker`] over `runtime().block_on(...)` so the heavy
/// work runs on a worker thread with the larger stack configured
/// here, rather than the (small) calling thread.
pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    #[cfg(test)]
    if PANIC_ON_NEXT_USE.with(|panic| panic.replace(false)) {
        panic!("injected runtime panic");
    }
    static RT: once_cell::sync::Lazy<tokio::runtime::Runtime> = once_cell::sync::Lazy::new(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_stack_size(WORKER_STACK_BYTES)
            .build()
            .expect("Failed to create tokio runtime for platform-wallet-ffi");

        #[cfg(feature = "tokio-metrics")]
        metrics::spawn_sampler(&rt);

        rt
    });
    &RT
}

/// Drive `future` to completion, moving the actual polling onto a
/// worker thread so the caller's stack size doesn't bound the
/// computation.
///
/// The calling thread still blocks (that's what FFI wants); it just
/// parks on a oneshot instead of driving the future itself.
pub(crate) fn block_on_worker<F>(future: F) -> F::Output
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let rt = runtime();
    rt.block_on(async move { rt.spawn(future).await.expect("tokio worker panicked") })
}

/// Run `work`, which keeps the processor busy for a while, from inside an
/// async call, and hand this worker's other tasks to another thread for as
/// long. It ends on the calling thread, so it may borrow what the call borrows.
/// On a runtime with one thread, or on none, it just runs.
pub(crate) fn keeping_other_tasks_running<T>(work: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current().map(|runtime| runtime.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(work),
        _ => work(),
    }
}

/// Run `work` on a blocking thread of the runtime, whose stack is the
/// large one, and return once it ended: `true` when it finished, `false`
/// when it panicked. Where panics unwind (Android and host builds) the
/// panic stays on that thread, so an `extern "C"` caller does not abort the
/// host with it. The iOS profiles build with `panic = "abort"`: there any
/// panic ends the process and nothing is returned.
///
/// Parks the calling thread on a channel and not on the runtime, so it is
/// safe on any thread, one inside a Tokio runtime included.
#[cfg(feature = "shielded")]
pub(crate) fn run_blocking_to_end(work: impl FnOnce() + Send + 'static) -> bool {
    let (ended, end) = std::sync::mpsc::channel();
    runtime().spawn_blocking(move || {
        work();
        let _ = ended.send(());
    });
    // An error is the sender dropped without sending: `work` panicked
    end.recv().is_ok()
}

/// Run `f` to completion on a freshly spawned scoped OS thread with the
/// same 8 MB stack the runtime workers get, blocking the caller until it
/// returns. Errors (instead of panicking) if the OS refuses to spawn
/// the thread, so `extern "C"` callers can surface the failure through
/// their `PlatformWalletFFIResult` rather than aborting the host.
///
/// Escape hatch for call sites that need big-stack polling but whose
/// future cannot satisfy [`block_on_worker`]'s `Send + 'static` bounds
/// (e.g. rustc's implied-lifetime-bound limitation, rust-lang/rust
/// issue #100013). The closure typically wraps
/// `runtime().block_on(...)` — the future is then created *and* polled
/// entirely on the big-stack thread, so no `Send`/`'static` proof is
/// needed for the future itself. Prefer [`block_on_worker`] where it
/// compiles: it reuses pooled runtime workers instead of paying a
/// thread spawn per call.
///
/// A panic inside `f` is propagated as a panic here, matching
/// [`block_on_worker`]'s "tokio worker panicked" convention — a panic
/// in the pass is a bug, not a recoverable condition.
pub(crate) fn run_on_big_stack_thread<T: Send>(f: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("pw-ffi-bigstack".into())
            .stack_size(WORKER_STACK_BYTES)
            .spawn_scoped(scope, f)?;
        Ok(handle.join().expect("big-stack FFI thread panicked"))
    })
}

/// What an export returns when [`run_on_big_stack_thread`] could not spawn
/// its thread: `ErrorWalletOperation`, as the startup and asset-lock resume
/// exports report it.
pub(crate) fn big_stack_spawn_failed(
    operation: &str,
    error: std::io::Error,
) -> PlatformWalletFFIResult {
    PlatformWalletFFIResult::err(
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        format!("failed to spawn the big-stack thread for {operation}: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host enables a send button when the prover warm-up returns, so the
    /// call must not return while the work still runs.
    #[cfg(feature = "shielded")]
    #[test]
    fn should_return_only_once_the_blocking_work_ended() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let done = Arc::new(AtomicBool::new(false));
        let work_done = done.clone();
        assert!(run_blocking_to_end(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            work_done.store(true, Ordering::SeqCst);
        }));
        assert!(done.load(Ordering::SeqCst));
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_report_blocking_work_that_panicked_also_inside_a_runtime() {
        assert!(!run_blocking_to_end(|| panic!("injected")));
        assert!(!runtime().block_on(async { run_blocking_to_end(|| panic!("injected")) }));
    }

    #[test]
    fn run_on_big_stack_thread_round_trips_return_value() {
        let out = run_on_big_stack_thread(|| 41 + 1).expect("spawn should succeed");
        assert_eq!(out, 42);
    }

    /// The whole point of the helper: recursion far past the ~512 KB
    /// host-thread stacks (and the 2 MB default test-thread stack)
    /// must complete on the 8 MB thread.
    #[test]
    fn run_on_big_stack_thread_survives_deep_recursion() {
        #[inline(never)]
        fn recurse(depth: u32) -> u64 {
            // ~1 KB frame the optimizer can't elide.
            let frame = std::hint::black_box([depth as u64; 128]);
            if depth == 0 {
                frame[0]
            } else {
                recurse(depth - 1) + std::hint::black_box(frame[127])
            }
        }

        // ~1000 frames * >1 KB each (debug frames run several KB with
        // the black_box copies) lands well past the ~512 KB iOS host
        // stacks this helper exists for, while staying comfortably
        // under WORKER_STACK_BYTES.
        let out = run_on_big_stack_thread(|| recurse(1_000)).expect("spawn should succeed");
        assert!(out > 0);
    }

    /// A blocking-pool thread has a runtime handle too: it is refused with a
    /// remedy that names the runtime, as it runs no wallet callback.
    /// Work that borrows from its caller ends on a worker of the shared runtime, on a runtime with
    /// one thread, where handing its tasks on would panic, and outside any runtime.
    #[test]
    fn should_run_busy_work_wherever_it_is_called_from() {
        async fn doubled(value: &u32) -> u32 {
            keeping_other_tasks_running(|| value * 2)
        }
        assert_eq!(block_on_worker(async { doubled(&4).await }), 8);
        let one_thread = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        assert_eq!(one_thread.block_on(doubled(&5)), 10);
        assert_eq!(keeping_other_tasks_running(|| 6 * 2), 12);
    }

    #[test]
    fn ensure_not_on_runtime_refuses_a_blocking_pool_thread() {
        let refused = runtime().block_on(async {
            tokio::task::spawn_blocking(|| ensure_not_on_runtime("test").is_err())
                .await
                .expect("blocking task")
        });
        assert!(refused);
        assert!(ensure_not_on_runtime("test").is_ok());
    }
}

#[cfg(feature = "tokio-metrics")]
mod metrics {
    use std::time::Duration;

    pub(super) fn spawn_sampler(rt: &tokio::runtime::Runtime) {
        let runtime_monitor = tokio_metrics::RuntimeMonitor::new(rt.handle());
        let mut rt_intervals = runtime_monitor.intervals();

        rt.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(r) = rt_intervals.next() else { break };

                tracing::info!(
                    target: "platform_wallet_ffi::metrics",
                    workers = r.workers_count,
                    live_tasks = r.live_tasks_count,
                    busy_ratio = r.busy_ratio(),
                    mean_poll_us = r.mean_poll_duration.as_micros() as u64,
                    mean_polls_per_park = r.mean_polls_per_park(),
                    steals = r.total_steal_count,
                    global_queue_depth = r.global_queue_depth,
                    local_queue_depth = r.total_local_queue_depth,
                    overflow = r.total_overflow_count,
                );
            }
        });
    }
}
