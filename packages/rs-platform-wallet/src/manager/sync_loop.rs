//! The lifecycle the periodic sync coordinators share.
//!
//! Every coordinator runs the same loop on a registry-owned OS thread,
//! admits a pass the same way (claim the `is_syncing` slot, then honor the
//! [`QuiesceGate`]) and drains it the same way. [`SyncLoop`] holds that
//! state and those steps; a coordinator embeds one and keeps what is its
//! own — the pass body, its result type, its completion event and, for the
//! shielded coordinator, its pass-cancellation token.
//!
//! The gate, the slot guard and the drain themselves ([`QuiesceGate`],
//! [`SyncSlotGuard`], [`drain_pass`]) live in the parent module.

use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dash_async::{ThreadRegistry, WorkerConfig};
use tokio::sync::Notify;

use crate::manager::{
    coordinator_worker_config, drain_pass, QuiesceGate, QuiesceGuard, SyncSlotGuard, WalletWorker,
    LATCHED_RETRY_INTERVAL,
};

/// The shortest sleep between passes of a loop that a working state transition stream covers:
/// the stream's matches wake it when something it syncs changes, so its timer is only a
/// backstop. A longer configured interval stays.
pub(crate) const STREAMED_SYNC_INTERVAL: Duration = Duration::from_secs(120);

/// Wait before the second pass a stream wake asks for, and before trying again when another
/// pass held the slot. The node a woken pass reads from may not have applied the matched block
/// yet: a second pass a few seconds later gives it the time. Best effort: both passes can still
/// be served an older state, and the backstop pass is the fallback.
pub(crate) const STREAM_FOLLOW_UP_DELAY: Duration = Duration::from_secs(5);

/// Passes a stream wake asks for: one at once and one [`STREAM_FOLLOW_UP_DELAY`] later.
const PASSES_PER_WAKE: u8 = 2;

/// What a state transition stream tells a coordinator's loop: run a pass now, and whether the
/// stream covers what the coordinator syncs, which slows its timer to
/// [`STREAMED_SYNC_INTERVAL`].
#[derive(Default)]
pub(crate) struct StreamTrigger {
    /// Ends the loop's sleep. A wake while a pass runs is kept, so the next sleep ends at once.
    wake: Notify,
    streamed: AtomicBool,
    /// Called whenever the loop is started, to start what watches the stream.
    on_loop_start: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl StreamTrigger {
    /// Run a pass as soon as the one in flight, if any, ends.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    /// Record whether a working stream covers what the coordinator syncs, returning whether
    /// one did before.
    pub(crate) fn set_streamed(&self, streamed: bool) -> bool {
        self.streamed.swap(streamed, Ordering::AcqRel)
    }

    /// Whether a working stream covers what the coordinator syncs.
    pub(crate) fn is_streamed(&self) -> bool {
        self.streamed.load(Ordering::Acquire)
    }

    /// Call `hook` whenever the loop is started. Only the first hook set is kept.
    pub(crate) fn on_loop_start(&self, hook: impl Fn() + Send + Sync + 'static) {
        let _ = self.on_loop_start.set(Box::new(hook));
    }

    fn loop_started(&self) {
        if let Some(hook) = self.on_loop_start.get() {
            hook();
        }
    }
}

/// Loop, admission and drain state of one sync coordinator.
pub(crate) struct SyncLoop {
    /// Registry key of this coordinator's loop thread.
    worker: WalletWorker,
    /// Shared registry that owns the loop's lifecycle: it spawns the OS
    /// thread, owns its cancellation token, and joins it at shutdown. A
    /// generation-guarded slot handles a `stop()` + quick `start()`
    /// without a stale loop clobbering the new one.
    registry: Arc<ThreadRegistry<WalletWorker>>,
    interval_secs: AtomicU64,
    is_syncing: AtomicBool,
    /// Gates new passes while a drain waits out an in-flight one, while a
    /// [`QuiesceGuard`] holder mutates state, and terminally once shutdown
    /// seals it. A pass bails (after taking the `is_syncing` slot) when it
    /// is closed, so once a drain observes `is_syncing == false` no
    /// further pass can start.
    gate: QuiesceGate,
    /// Unix seconds of the last completed pass. `0` = never.
    last_sync_unix: AtomicU64,
    /// What a state transition stream tells the loop.
    trigger: StreamTrigger,
    /// Sweeps admitted so far, the loop's or a manual `sync_now`: tells the loop whether a
    /// sweep ran after a stream wake. A one-wallet pass is not one.
    sweeps: AtomicU64,
}

/// Outcome of asking to run a pass.
#[must_use = "check admission and hold the permit until the pass and its callbacks finish"]
pub(crate) enum Admission<'a> {
    /// The pass may run; it holds the slot until the permit drops.
    Admitted(PassPermit<'a>),
    /// Another pass holds the slot.
    Busy,
    /// The slot was free but the gate is closed (a drain in flight, a
    /// held guard, a latched timeout or the seal). The slot has been
    /// released again.
    Closed,
}

/// Holds a coordinator's `is_syncing` slot for one pass and releases it on
/// drop, **including panic unwind out of the pass body**. Declare it where
/// the pass starts: it must outlive the completion-event dispatch, so a
/// drain waiting on the slot also waits out the host callback.
pub(crate) struct PassPermit<'a> {
    _slot: SyncSlotGuard<'a>,
}

impl SyncLoop {
    pub(crate) fn new(
        worker: WalletWorker,
        registry: Arc<ThreadRegistry<WalletWorker>>,
        default_interval_secs: u64,
    ) -> Self {
        Self {
            worker,
            registry,
            interval_secs: AtomicU64::new(default_interval_secs),
            is_syncing: AtomicBool::new(false),
            gate: QuiesceGate::default(),
            last_sync_unix: AtomicU64::new(0),
            trigger: StreamTrigger::default(),
            sweeps: AtomicU64::new(0),
        }
    }

    /// What a state transition stream tells the loop.
    pub(crate) fn trigger(&self) -> &StreamTrigger {
        &self.trigger
    }

    /// How long the loop sleeps between passes: the interval, or at least
    /// [`STREAMED_SYNC_INTERVAL`] while a working stream covers what it syncs.
    pub(crate) fn pace(&self) -> Duration {
        let interval = self.interval();
        if self.trigger.is_streamed() {
            interval.max(STREAMED_SYNC_INTERVAL)
        } else {
            interval
        }
    }

    /// Set the polling interval. Clamped to a minimum of 1s. The running
    /// loop picks this up on its next sleep.
    pub(crate) fn set_interval(&self, interval: Duration) {
        let secs = interval.as_secs().max(1);
        self.interval_secs.store(secs, Ordering::Release);
    }

    /// Current polling interval.
    pub(crate) fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_secs.load(Ordering::Acquire))
    }

    /// Whether the background loop is currently running.
    pub(crate) fn is_running(&self) -> bool {
        self.registry.is_running(self.worker)
    }

    /// Whether a sync pass is in flight right now.
    pub(crate) fn is_syncing(&self) -> bool {
        self.is_syncing.load(Ordering::Acquire)
    }

    /// Unix seconds of the last completed pass, or `None` if no pass has
    /// ever completed.
    pub(crate) fn last_sync_unix_seconds(&self) -> Option<u64> {
        match self.last_sync_unix.load(Ordering::Acquire) {
            0 => None,
            n => Some(n),
        }
    }

    /// Request cancellation of the loop thread. Cancel-only: a pass
    /// already running keeps going; [`drain`](Self::drain) is the barrier.
    pub(crate) fn cancel_loop(&self) {
        self.registry.cancel(self.worker);
    }

    /// Ask to run a pass: claim the `is_syncing` slot, then honor the gate.
    pub(crate) fn admit(&self) -> Admission<'_> {
        // A drained timeout latch is cleared here as well as in
        // `start_sync_loop`: with no loop running, a one-shot pass after a
        // timed-out drain would otherwise bail on the stale latch until
        // something restarted the loop. Safe before the CAS — a false
        // `is_syncing` means no pass is in flight — and the gate check
        // after the CAS still honors a live hold or the seal.
        self.gate.reopen_if_drained(&self.is_syncing);
        if self
            .is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Admission::Busy;
        }
        // Clears `is_syncing` on every exit path — including panic unwind —
        // so a failed pass can never wedge a drain.
        let slot = SyncSlotGuard(&self.is_syncing);

        // A drain may have closed the gate between our CAS and here; if
        // so, release the slot and bail without running a pass so the
        // drain can complete and its caller gets a true barrier.
        if self.gate.is_closed() {
            return Admission::Closed;
        }
        Admission::Admitted(PassPermit { _slot: slot })
    }

    /// [`admit`](Self::admit) a sweep of every wallet, counted as one: a stream wake owes the
    /// loop sweeps, which a one-wallet pass does not pay.
    pub(crate) fn admit_sweep(&self) -> Admission<'_> {
        let admission = self.admit();
        if matches!(admission, Admission::Admitted(_)) {
            self.sweeps.fetch_add(1, Ordering::AcqRel);
        }
        admission
    }

    /// Whether new sync passes are currently barred — a drain in flight, a
    /// held guard, a latched timeout, or the terminal seal `shutdown`
    /// applies. A pass that outlived a drain reads this before it stores.
    pub(crate) fn admission_closed(&self) -> bool {
        self.gate.is_closed()
    }

    /// Latch admission closed until the pass now holding the slot has
    /// released it — what a timed-out [`drain`](Self::drain) does itself.
    /// For a coordinator whose drain has a second wait of its own that can
    /// time out after the slot fell.
    pub(crate) fn latch_admission_closed(&self) {
        self.gate.latch_closed();
    }

    /// Close admission for good. Call it while still holding the drain's
    /// guard, so the guard's drop cannot reopen the gate.
    pub(crate) fn seal_admission(&self) {
        self.gate.seal();
    }

    /// Record `unix` as the completion time of the pass that just ran.
    pub(crate) fn record_completed(&self, unix: u64) {
        self.last_sync_unix.store(unix, Ordering::Release);
    }

    /// Wall-clock unix seconds, `0` if the clock is before the epoch.
    pub(crate) fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Close admission, call `stop`, then wait up to `budget` for the
    /// in-flight pass to release the slot — see [`drain_pass`].
    ///
    /// The returned guard keeps admission shut until it drops. `None`
    /// means the pass did not drain in time: the gate is left latched
    /// closed and the caller must fail closed.
    pub(crate) async fn drain(
        &self,
        stop: impl FnOnce(),
        budget: Duration,
    ) -> Option<QuiesceGuard<'_>> {
        drain_pass(&self.gate, &self.is_syncing, stop, budget).await
    }

    /// [`drain`](Self::drain) that **seals** the gate: admission never
    /// reopens on this coordinator instance. Returns whether the pass
    /// drained.
    pub(crate) async fn drain_sealed(&self, stop: impl FnOnce(), budget: Duration) -> bool {
        let guard = self.drain(stop, budget).await;
        let drained = guard.is_some();
        // Seal before the guard drops so its Drop cannot reopen.
        self.seal_admission();
        drop(guard);
        drained
    }

    /// Test-only: claim the `is_syncing` slot and never release it,
    /// standing in for a pass wedged in a network / persister await.
    /// Returns `false` if the slot was already taken.
    #[cfg(test)]
    pub(crate) fn wedge_slot_for_test(&self) -> bool {
        self.is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Test-only: release a slot taken by
    /// [`wedge_slot_for_test`](Self::wedge_slot_for_test), as the wedged
    /// pass finally draining would.
    #[cfg(test)]
    pub(crate) fn release_slot_for_test(&self) {
        self.is_syncing.store(false, Ordering::Release);
    }
}

/// A coordinator whose background loop [`start_sync_loop`] can run.
pub(crate) trait SyncCoordinator: Send + Sync + 'static {
    /// The loop state this coordinator embeds.
    fn sync_loop(&self) -> &SyncLoop;

    /// One pass at the background cadence; its result is discarded. The
    /// future is polled on the loop thread, so it need not be `Send`.
    fn background_pass(&self) -> impl Future<Output = ()>;
}

/// Start `this` coordinator's background loop. Idempotent — a no-op if the
/// loop is already running, or if teardown has begun.
///
/// The loop runs on a dedicated registry-owned OS thread, not on a tokio
/// worker: the SDK futures a pass drives are `!Send`, so they cannot ride
/// on `tokio::spawn`. `Handle::block_on` keeps them on the main runtime's
/// reactor; only the polling thread is dedicated. `stack_size` overrides
/// the platform default stack for that thread, and `label` names the
/// coordinator in the log line below.
///
/// The first pass runs immediately; later ones every [`SyncLoop::pace`], or
/// sooner when a state transition stream wakes the loop.
pub(crate) fn start_sync_loop<C: SyncCoordinator>(
    this: Arc<C>,
    stack_size: Option<NonZeroUsize>,
    label: &'static str,
) {
    let handle = tokio::runtime::Handle::current();
    let started = Arc::clone(&this);
    let sync = this.sync_loop();
    let registry = Arc::clone(&sync.registry);
    let worker = sync.worker;
    let cfg = WorkerConfig {
        stack_size,
        ..coordinator_worker_config()
    };
    // A timed-out drain latched the gate; reopen it once the wedged pass
    // has drained (now, or after each pass below).
    if !sync.gate.reopen_if_drained(&sync.is_syncing) {
        tracing::debug!(
            "{label} sync loop started behind a wedged pass; passes resume once it drains"
        );
    }
    // The registry owns the whole lifecycle under one slot lock: it takes
    // the `closing` / `clearing` latches, installs the cancellation token,
    // spawns the thread, and parks any still-draining prior generation, so
    // there is no check-then-spawn gap to race.
    registry.start_thread(worker, cfg, move |cancel| {
        handle.block_on(async move {
            let sync = this.sync_loop();
            // Passes still owed to the last stream wake. A pass that could not run, because
            // another held the slot, stays owed and is tried again soon.
            let mut owed: u8 = 0;
            loop {
                if cancel.is_cancelled() {
                    break;
                }

                let swept = sync.sweeps.load(Ordering::Acquire);
                this.background_pass().await;
                if sync.sweeps.load(Ordering::Acquire) != swept {
                    owed = owed.saturating_sub(1);
                }

                // The pass clears a drained latch itself before its slot CAS.
                // Sample the latch AFTER the pass, so a latch raised or cleared
                // while it ran is what picks the cadence: behind a still-wedged
                // pass the call above bailed, so poll the slot briskly instead of
                // sleeping a full interval and passes resume promptly once that
                // pass drains.
                let gate_open = sync.gate.reopen_if_drained(&sync.is_syncing);
                let interval = if !gate_open {
                    sync.interval().min(LATCHED_RETRY_INTERVAL)
                } else if owed > 0 {
                    sync.interval().min(STREAM_FOLLOW_UP_DELAY)
                } else {
                    sync.pace()
                };
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = sync.trigger.wake.notified() => owed = PASSES_PER_WAKE,
                    _ = cancel.cancelled() => break,
                }
            }
        });
    });
    // After the loop is registered, so what it starts sees the loop running.
    started.sync_loop().trigger.loop_started();
}

#[cfg(test)]
mod tests;
